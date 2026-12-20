//! Kernel additions for the app integration: trade data facades, trade-event gating, the rpc helper,
//! configuration schemas, adopted tables and `call_hook`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::post;
use axum::Router;
use http_body_util::BodyExt;
use sealpilot_kernel::events::{Dir, TradeClosed, Trip};
use sealpilot_kernel::testing::{eventually, manifest_toml, test_kernel, FnPlugin};
use sealpilot_kernel::{
    AccountInfo, AccountStore, BoxFuture, Ctx, FillQuery, FillRecord, HookLimits, KernelError,
    LivePosition, Manifest, Plugin, Result, TradeQuery, TradeStore, TripRecord, LABEL_MASK,
};
use serde_json::{json, Value};
use tower::ServiceExt;

fn trip(key: &str, closed_ms: i64) -> Trip {
    Trip {
        key: key.into(),
        inst: "BTC-USDT-SWAP".into(),
        base: "BTC".into(),
        dir: Dir::Long,
        opened_ms: closed_ms - 1000,
        closed_ms,
        entry_px: 1.0,
        exit_px: 2.0,
        max_qty: 1.0,
        notional: 1.0,
        gross: 1.0,
        fee: 0.0,
        funding: 0.0,
        net: 1.0,
        liquidated: false,
        carried: false,
        leverage: None,
    }
}

/// Accounts 1 ("Main") and 2 ("Alt"), one trip each.
struct Store;

#[async_trait]
impl TradeStore for Store {
    async fn trips(&self, q: &TradeQuery) -> Result<Vec<TripRecord>> {
        Ok([(1, "Main"), (2, "Alt")]
            .into_iter()
            .filter(|(a, _)| q.accounts.is_empty() || q.accounts.contains(a))
            .map(|(a, l)| TripRecord {
                account: a,
                account_label: l.into(),
                trip: trip(&format!("k{a}"), 10),
                adds: None,
            })
            .collect())
    }
    async fn fills(&self, _: &FillQuery) -> Result<Vec<FillRecord>> {
        Ok(Vec::new())
    }
    async fn live(&self, _: &[i64]) -> Result<Vec<LivePosition>> {
        Ok(Vec::new())
    }
}

#[async_trait]
impl AccountStore for Store {
    async fn accounts(&self) -> Result<Vec<AccountInfo>> {
        Ok(vec![AccountInfo {
            id: 1,
            exchange: "okx".into(),
            kind: "okx".into(),
            label: "Main".into(),
        }])
    }
}

type Slot = Arc<Mutex<Option<Ctx>>>;

fn keeper(id: &str, extra: &str, slot: Slot) -> Box<dyn Plugin> {
    FnPlugin::new(&manifest_toml(id, extra), move |ctx, _| {
        let slot = slot.clone();
        Box::pin(async move {
            *slot.lock().unwrap() = Some(ctx);
            Ok(())
        })
    })
}

fn ctx_of(slot: &Slot) -> Ctx {
    slot.lock().unwrap().clone().expect("plugin applied")
}

#[tokio::test]
async fn trade_reads_follow_grants_and_mask_labels() {
    let (all, one, none, labels) = (
        Slot::default(),
        Slot::default(),
        Slot::default(),
        Slot::default(),
    );
    let tk = test_kernel()
        .trades(Arc::new(Store))
        .accounts(Arc::new(Store))
        .plugin(keeper(
            "acme.all",
            "default = \"on\"\n[permissions]\nread = [\"trades\", \"accounts\"]",
            all.clone(),
        ))
        .plugin(keeper(
            "acme.one",
            "default = \"on\"\n[permissions]\nread = [\"trades{accounts=[2]}\"]",
            one.clone(),
        ))
        .plugin(keeper("acme.none", "default = \"on\"", none.clone()))
        .plugin(keeper(
            "acme.labels",
            "default = \"on\"\n[permissions]\nread = [\"trades\", \"accounts.labels\"]",
            labels.clone(),
        ))
        .start()
        .await
        .unwrap();
    tk.settle().await;

    let rows = ctx_of(&all)
        .trades()
        .trips(TradeQuery::default())
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.account_label == LABEL_MASK));
    let acc = ctx_of(&all).accounts().list().await.unwrap();
    assert_eq!(acc[0].label, LABEL_MASK);

    let rows = ctx_of(&labels)
        .trades()
        .trips(TradeQuery::default())
        .await
        .unwrap();
    assert_eq!(rows[0].account_label, "Main");

    let one = ctx_of(&one);
    let rows = one.trades().trips(TradeQuery::default()).await.unwrap();
    assert_eq!(rows.iter().map(|r| r.account).collect::<Vec<_>>(), vec![2]);
    let err = one
        .trades()
        .trips(TradeQuery {
            accounts: vec![1],
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(KernelError::is_permission_denied(&err));
    assert!(KernelError::is_permission_denied(
        &one.accounts().list().await.unwrap_err()
    ));

    let err = ctx_of(&none).trades().live(vec![]).await.unwrap_err();
    assert!(KernelError::is_permission_denied(&err));
    let audit = tk.audit_log(Some("acme.none"), 10).await.unwrap();
    assert!(audit.iter().any(|e| !e.ok && e.permission == "read:trades"));
}

fn listener(id: &str, read: &str, seen: Arc<Mutex<Vec<i64>>>) -> Box<dyn Plugin> {
    let m = manifest_toml(
        id,
        &format!("default = \"on\"\n[permissions]\nread = [{read}]\n[events]\nlisten = [\"trade.closed@1\"]"),
    );
    FnPlugin::new(&m, move |ctx, _| {
        let seen = seen.clone();
        Box::pin(async move {
            ctx.on::<TradeClosed>(move |_, ev| {
                seen.lock().unwrap().push(ev.account);
                Box::pin(async {})
            })?;
            Ok(())
        })
    })
}

#[tokio::test]
async fn trade_events_need_read_trades_and_follow_the_filter() {
    let all = Arc::new(Mutex::new(Vec::new()));
    let two = Arc::new(Mutex::new(Vec::new()));
    let none = Arc::new(Mutex::new(Vec::new()));
    let tk = test_kernel()
        .plugin(listener("acme.all", "\"trades\"", all.clone()))
        .plugin(listener(
            "acme.two",
            "\"trades{accounts=[2]}\"",
            two.clone(),
        ))
        .plugin(listener("acme.none", "", none.clone()))
        .start()
        .await
        .unwrap();
    tk.settle().await;
    assert!(matches!(
        tk.state_of("acme.none"),
        Some(sealpilot_kernel::PluginState::Failed { .. })
    ));
    for a in [1, 2] {
        tk.emit(TradeClosed {
            account: a,
            key: format!("k{a}"),
            trip: trip("k", 5),
            history_key: None,
            reported: None,
            seen: None,
            test: false,
        })
        .await
        .unwrap();
    }
    assert!(eventually(Duration::from_secs(2), || all.lock().unwrap().len() == 2).await);
    assert!(eventually(Duration::from_secs(2), || two.lock().unwrap().len() == 1).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(*two.lock().unwrap(), vec![2]);
    assert!(none.lock().unwrap().is_empty());
}

/// The browser event stream (`Kernel::subscribe` + `Kernel::may_receive`) filters per plugin exactly like
/// kernel listeners: a filtered grant receives only its accounts' events, no grant receives none, and an
/// event the manifest does not listen to, or a disabled plugin, receives nothing.
#[tokio::test]
async fn tapped_events_follow_each_plugins_grants() {
    let none = Arc::new(Mutex::new(Vec::new()));
    let tk = test_kernel()
        .plugin(listener("acme.all", "\"trades\"", none.clone()))
        .plugin(listener(
            "acme.two",
            "\"trades{accounts=[2]}\"",
            none.clone(),
        ))
        .plugin(listener("acme.none", "", none.clone()))
        .plugin(listener("acme.off", "\"trades\"", none.clone()))
        .start()
        .await
        .unwrap();
    tk.settle().await;
    tk.disable("acme.off").await.unwrap();
    let mut rx = tk.subscribe();
    for a in [1, 2] {
        tk.emit(TradeClosed {
            account: a,
            key: format!("k{a}"),
            trip: trip("k", 5),
            history_key: None,
            reported: None,
            seen: None,
            test: false,
        })
        .await
        .unwrap();
    }
    tk.emit(sealpilot_kernel::events::DayClosed {
        day: "2026-01-01".into(),
        tz: "UTC".into(),
    })
    .await
    .unwrap();
    let mut got = Vec::new();
    for _ in 0..3 {
        let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let who: Vec<&str> = [
            "acme.all",
            "acme.two",
            "acme.none",
            "acme.off",
            "acme.ghost",
        ]
        .into_iter()
        .filter(|id| tk.may_receive(id, &ev))
        .collect();
        got.push((
            ev.event.clone(),
            ev.payload["account"].clone(),
            who.join(","),
        ));
    }
    assert_eq!(
        got,
        vec![
            ("trade.closed".into(), json!(1), "acme.all".into()),
            ("trade.closed".into(), json!(2), "acme.all,acme.two".into()),
            // Nobody's manifest listens to day.closed.
            ("day.closed".into(), Value::Null, String::new()),
        ]
    );
    // A trade event whose payload names no account is withheld from a filtered grant.
    let bare = sealpilot_kernel::TappedEvent {
        event: "trade.closed".into(),
        version: 1,
        payload: json!({"key": "x"}),
        seq: None,
        test: false,
    };
    assert!(tk.may_receive("acme.all", &bare));
    assert!(!tk.may_receive("acme.two", &bare));
    // A string account id matches like a number does.
    let s = sealpilot_kernel::TappedEvent {
        payload: json!({"account": "2"}),
        ..bare
    };
    assert!(tk.may_receive("acme.two", &s));
}

async fn send(app: &Router, uri: &str, body: &str) -> (StatusCode, Value) {
    let res = app
        .clone()
        .oneshot(
            Request::post(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let st = res.status();
    let b = res.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

#[tokio::test]
async fn rpc_helper_serves_listed_methods_only() {
    let refused = Arc::new(Mutex::new(None));
    let r2 = refused.clone();
    let p = FnPlugin::new(
        &manifest_toml(
            "acme.rpc",
            "default = \"on\"\n[permissions]\nroutes = [\"api\"]\n[client]\nremote = [\"sum\", \"fail\"]",
        ),
        move |ctx, _| {
            let r2 = r2.clone();
            Box::pin(async move {
                ctx.rpc("sum", |_, args: Value| async move {
                    let n: i64 = args["xs"].as_array().into_iter().flatten().filter_map(Value::as_i64).sum();
                    Ok(json!({ "sum": n }))
                })?;
                ctx.rpc("fail", |ctx: Ctx, _| async move {
                    ctx.trades().trips(TradeQuery::default()).await?;
                    Ok(Value::Null)
                })?;
                *r2.lock().unwrap() = Some(ctx.rpc("secret", |_, _| async { Ok(Value::Null) }).is_err());
                Ok(())
            })
        },
    );
    let tk = test_kernel().plugin(p).start().await.unwrap();
    tk.settle().await;
    assert_eq!(
        *refused.lock().unwrap(),
        Some(true),
        "unlisted method refused"
    );
    let app = tk.router();
    let (st, v) = send(&app, "/api/p/acme.rpc/rpc/sum", r#"{"xs":[1,2,3]}"#).await;
    assert_eq!((st, v), (StatusCode::OK, json!({"sum": 6})));
    let (st, v) = send(&app, "/api/p/acme.rpc/rpc/sum", "not json").await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, _) = send(&app, "/api/p/acme.rpc/rpc/fail", "").await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send(&app, "/api/p/acme.rpc/rpc/secret", "{}").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    tk.disable("acme.rpc").await.unwrap();
    let (st, _) = send(&app, "/api/p/acme.rpc/rpc/sum", "{}").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

struct Schema(&'static Manifest);

impl Plugin for Schema {
    fn manifest(&self) -> &'static Manifest {
        self.0
    }
    fn apply<'a>(&'a self, _: Ctx, _: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn config_schema(&self) -> Option<Value> {
        Some(json!({
            "type": "object",
            "properties": {"days": {"type": "integer", "minimum": 1, "maximum": 90}},
            "additionalProperties": false
        }))
    }
}

#[tokio::test]
async fn configure_validates_against_the_schema() {
    let m = Manifest::parse(&manifest_toml("acme.cfg", ""))
        .unwrap()
        .leak();
    let tk = test_kernel()
        .plugin(Box::new(Schema(m)))
        .start()
        .await
        .unwrap();
    tk.configure("acme.cfg", json!({"days": 30})).await.unwrap();
    for bad in [
        json!({"days": 0}),
        json!({"days": "x"}),
        json!({"other": 1}),
        json!([1]),
    ] {
        let e = tk.configure("acme.cfg", bad.clone()).await.unwrap_err();
        match KernelError::of(&e) {
            Some(KernelError::InvalidConfig(p)) => assert!(!p.is_empty(), "{bad}"),
            other => panic!("{bad}: {other:?}"),
        }
    }
    assert_eq!(tk.config("acme.cfg"), Some(json!({"days": 30})));
    assert!(tk.config_schema("acme.cfg").is_some());
}

fn adopter(id: &str) -> Box<dyn Plugin> {
    FnPlugin::new(
        &manifest_toml(
            id,
            "default = \"on\"\n[permissions]\nroutes = [\"hook\"]\n[storage]\nadopt = [\"health_days\"]",
        ),
        |ctx, _| {
            Box::pin(async move {
                let db = ctx.db();
                ctx.hook(
                    Router::new().route(
                        "/in",
                        post(move |body: String| {
                            let db = db.clone();
                            async move {
                                db.execute("INSERT INTO health_days (day, ts) VALUES (?, ?)", &[json!(1), json!(body.len())])
                                    .await
                                    .map(|n| n.to_string())
                                    .unwrap_or_else(|e| e.to_string())
                            }
                        }),
                    ),
                    HookLimits {
                        max_body: 16,
                        per_hour: 100,
                        require_token: true,
                    },
                )?;
                Ok(())
            })
        },
    )
}

#[tokio::test]
async fn adopted_tables_and_call_hook() {
    // The app table exists before the kernel starts, as the app's migrations ran first.
    let (pool, path) = sealpilot_kernel::testing::temp_pool().await.unwrap();
    sqlx::query("CREATE TABLE health_days (day INTEGER PRIMARY KEY, ts INTEGER NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE accounts (id INTEGER, secret TEXT)")
        .execute(&pool)
        .await
        .unwrap();
    let mut cfg = sealpilot_kernel::KernelConfig::new(pool.clone());
    cfg.include_builtin = false;
    cfg.plugins = vec![adopter("health.one"), adopter("health.two")];
    let k = sealpilot_kernel::Kernel::start(cfg).await.unwrap();
    k.settle().await;
    // The first claim wins; the second plugin is refused.
    assert_eq!(
        k.table_owners().await.unwrap(),
        vec![("health_days".to_string(), "health.one".to_string())]
    );
    assert!(k.rejected().iter().any(|(id, _)| id == "health.two"));
    assert!(k.state_of("health.two").is_none());

    // The hook has no token set: the public path refuses, call_hook does not check it.
    let app = k.router();
    let res = app
        .clone()
        .oneshot(
            Request::post("/hook/health.one/in")
                .body(Body::from("abc"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let res = k
        .call_hook(
            "health.one",
            Request::post("/in").body(Body::from("abc")).unwrap(),
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], b"1");
    // Limits still apply.
    let res = k
        .call_hook(
            "health.one",
            Request::post("/in")
                .body(Body::from("x".repeat(64)))
                .unwrap(),
        )
        .await;
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM health_days")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1);

    // Adopted tables are never dropped on purge, and the claim goes with uninstall.
    k.uninstall("health.one", true).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM health_days")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
    assert!(k.table_owners().await.unwrap().is_empty());
    let res = k
        .call_hook(
            "health.one",
            Request::post("/in").body(Body::from("a")).unwrap(),
        )
        .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    drop(k);
    drop(pool);
    for s in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{s}", path.display()));
    }
}

/// A self-test trade (`test: true`) reaches the official rules engines only, is never logged, and comes out of
/// the tap marked `test`; the same trade without the mark reaches every listener and is logged.
#[tokio::test]
async fn test_events_reach_only_the_rules_engines_and_are_never_logged() {
    let engine = Arc::new(Mutex::new(Vec::new()));
    let other = Arc::new(Mutex::new(Vec::new()));
    let tk = test_kernel()
        .plugin(listener("rules.probe", "\"trades\"", engine.clone()))
        .plugin(listener("acme.all", "\"trades\"", other.clone()))
        .start()
        .await
        .unwrap();
    tk.settle().await;
    let logged = || async {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM kernel_event_log")
            .fetch_one(tk.pool())
            .await
            .unwrap()
    };
    let before = logged().await;
    let mut rx = tk.subscribe();
    let ev = |test| TradeClosed {
        account: 7,
        key: "k7".into(),
        trip: trip("k", 5),
        history_key: None,
        reported: None,
        seen: None,
        test,
    };
    tk.parallel(ev(true)).await.unwrap();
    assert_eq!(*engine.lock().unwrap(), vec![7]);
    assert!(other.lock().unwrap().is_empty());
    assert_eq!(logged().await, before, "a test event is never logged");
    let tapped = rx.try_recv().unwrap();
    assert!(tapped.test && tapped.seq.is_none());
    assert_eq!(tapped.payload["test"], json!(true));
    // A JSON payload marked test (as a WASM host would emit it) is a test too.
    tk.emit_json(
        "trade.closed",
        1,
        true,
        serde_json::to_value(ev(true)).unwrap(),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(other.lock().unwrap().is_empty());
    assert_eq!(logged().await, before);
    // Unmarked: everyone hears it, and it is logged.
    tk.parallel(ev(false)).await.unwrap();
    assert_eq!(*other.lock().unwrap(), vec![7]);
    assert_eq!(logged().await, before + 1);
    let tapped = rx.try_recv().unwrap();
    let tapped = if tapped.test {
        rx.try_recv().unwrap()
    } else {
        tapped
    };
    assert!(!tapped.test && tapped.payload.get("test").is_none());
}
