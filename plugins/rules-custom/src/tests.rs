use super::*;
use sealpilot_kernel::events::{Dir, LiveTrip};
use sealpilot_kernel::journal::{AlertQuery, AlertRecord, JournalStore, LiveView, StopRecord};
use sealpilot_kernel::stores::{
    AccountInfo, AccountStore, FillQuery, FillRecord, LivePosition, TradeStore, TripRecord,
};
use sealpilot_kernel::testing::{test_kernel, TestKernel};
use std::time::Duration;

sealpilot_kernel::assert_manifest!("plugin.toml");

struct Stores;

/// More closed trades than one store answer holds ([`MAX_ROWS`]): the replay test reads them page by page.
const HISTORY: usize = MAX_ROWS as usize + 5;

fn record(i: i64) -> TripRecord {
    TripRecord {
        account: 1,
        account_label: "Main".into(),
        trip: sealpilot_kernel::events::Trip {
            key: format!("t{i}"),
            inst: "BTC-USDT-SWAP".into(),
            base: "BTC".into(),
            dir: Dir::Long,
            opened_ms: i * 60_000,
            closed_ms: i * 60_000 + 30_000,
            entry_px: 100.0,
            exit_px: 99.0,
            max_qty: 1.0,
            notional: 100.0,
            gross: -1.0,
            fee: 0.0,
            funding: 0.0,
            net: -1.0,
            liquidated: false,
            carried: false,
            leverage: None,
        },
        adds: (i % 10 == 0).then_some(sealpilot_kernel::AddCounts {
            adds: 3,
            adds_to_loser: 2,
        }),
    }
}

#[async_trait]
impl JournalStore for Stores {
    async fn stops(&self) -> Result<Vec<StopRecord>> {
        Ok(Vec::new())
    }
    async fn rules(&self) -> Result<Value> {
        Ok(json!({"alert_lang": "zh"}))
    }
    async fn set_rules(&self, r: Value) -> Result<Value> {
        Ok(r)
    }
    async fn alerts(&self, _: &AlertQuery) -> Result<Vec<AlertRecord>> {
        Ok(Vec::new())
    }
    async fn set_alert_advice(&self, _: i64, _: &str) -> Result<()> {
        Ok(())
    }
    async fn live(&self) -> Result<Option<LiveView>> {
        Ok(None)
    }
}

#[async_trait]
impl TradeStore for Stores {
    /// [`HISTORY`] closed trades, one a minute, newest first as the app's store answers; every tenth has fills.
    async fn trips(&self, q: &TradeQuery) -> Result<Vec<TripRecord>> {
        Ok((0..HISTORY)
            .rev()
            .map(|i| record(i as i64))
            .filter(|r| {
                q.matches(
                    r.account,
                    &r.trip.inst,
                    &r.trip.base,
                    None,
                    r.trip.closed_ms,
                )
            })
            .take(q.cap())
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
impl AccountStore for Stores {
    async fn accounts(&self) -> Result<Vec<AccountInfo>> {
        Ok(vec![AccountInfo {
            id: 1,
            exchange: "okx".into(),
            kind: "okx".into(),
            label: "Main".into(),
        }])
    }
}

async fn kernel() -> TestKernel {
    let s = Arc::new(Stores);
    let tk = test_kernel()
        .plugin(plugin())
        .journal(s.clone())
        .trades(s.clone())
        .accounts(s)
        .start()
        .await
        .unwrap();
    sqlx_like_create(&tk).await;
    tk
}

/// The app's table (migration 0006).
async fn sqlx_like_create(tk: &TestKernel) {
    let sql = include_str!("../../../crates/sealpilot/migrations/0006_custom_rules.sql");
    let sql: String = sql
        .lines()
        .filter(|l| !l.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");
    for stmt in sql.split(';').filter(|s| s.contains("CREATE")) {
        sqlx::query(sqlx::AssertSqlSafe(stmt))
            .execute(tk.pool())
            .await
            .unwrap();
    }
}

async fn add(tk: &TestKernel, id: i64, source: &str) {
    sqlx::query("INSERT INTO custom_rules (id, name, source, enabled, created_at, updated_at) VALUES (?, ?, ?, 1, 0, 0)")
        .bind(id)
        .bind(format!("rule {id}"))
        .bind(source)
        .execute(tk.pool())
        .await
        .unwrap();
}

fn pass(ts: i64) -> LivePass {
    let t = LiveTrip {
        key: "1|BTC-USDT-SWAP|long".into(),
        account: 1,
        inst: "BTC-USDT-SWAP".into(),
        base: "BTC".into(),
        dir: Dir::Long,
        first_seen: 0,
        opened_ms: 0,
        entry: 100.0,
        mark: 100.0,
        qty: 2.0,
        upl: 0.0,
        notional: 200.0,
        last_qty: 2.0,
        last_upl: 0.0,
        max_qty: 2.0,
        max_notional: 200.0,
        stop_frac: 0.0,
        stop_loss: 0.0,
        closed_ms: None,
        first_full_ms: None,
        first_stop: None,
    };
    LivePass {
        ts,
        trips: [(t.key.clone(), t)].into(),
        ..Default::default()
    }
}

async fn broken_after(tk: &TestKernel, p: LivePass) -> Vec<Value> {
    let mut rx = tk.subscribe();
    tk.parallel(p).await.unwrap();
    let mut out = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
    while let Ok(Ok(e)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if e.event == "rule.broken" {
            out.push(e.payload);
        }
    }
    out
}

#[tokio::test]
async fn runs_the_owners_rules_on_each_pass() {
    let tk = kernel().await;
    add(
        &tk,
        1,
        "export default { name: 'Big', check(ctx) { for (const p of ctx.positions) if (p.qty > 1) ctx.alert(`big ${p.symbol} ${p.accountLabel}`, { key: p.symbol }) } }",
    )
    .await;
    tk.enable(ID).await.unwrap();
    let e = broken_after(&tk, pass(1_000)).await;
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!(e[0]["rule_id"], "custom");
    assert_eq!(e[0]["alert_key"], "custom:1:BTC-USDT-SWAP");
    assert_eq!(e[0]["msg_key"], "custom");
    assert_eq!(e[0]["params"]["text"], "big BTC-USDT-SWAP Main");
    // Once per key.
    assert!(broken_after(&tk, pass(2_000)).await.is_empty());
    let engines = tk.services_of::<dyn RuleEngine>();
    assert_eq!(engines[0].1.rules()[0].name, "rule 1");
    // Off: nothing runs.
    tk.disable(ID).await.unwrap();
    assert!(broken_after(&tk, pass(9_000_000)).await.is_empty());
}

#[tokio::test]
async fn a_failing_rule_is_turned_off() {
    let tk = kernel().await;
    add(&tk, 2, "export default { check(ctx) { ctx.nope.x } }").await;
    sqlx::query("UPDATE custom_rules SET failures = 9")
        .execute(tk.pool())
        .await
        .unwrap();
    tk.enable(ID).await.unwrap();
    let e = broken_after(&tk, pass(5)).await;
    assert_eq!(e.len(), 1);
    assert!(e[0]["params"]["text"].as_str().unwrap().contains("已停用"));
    let on: i64 = sqlx::query_scalar("SELECT enabled FROM custom_rules WHERE id = 2")
        .fetch_one(tk.pool())
        .await
        .unwrap();
    assert_eq!(on, 0);
}

// ---- the owner's routes (gap: create, edit and test went through the app) ----

async fn call(app: &axum::Router, method: &str, uri: &str, body: Value) -> (u16, Value) {
    use tower::ServiceExt;
    let res = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let st = res.status().as_u16();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 24)
        .await
        .unwrap();
    let v = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()));
    (st, v)
}

const P: &str = "/api/p/rules.custom";

#[tokio::test]
async fn routes_create_edit_test_and_delete_rules() {
    let tk = kernel().await;
    tk.enable(ID).await.unwrap();
    let app = tk.router();
    let (st, v) = call(&app, "GET", &format!("{P}/rules"), json!(null)).await;
    assert_eq!((st, v), (200, json!([])));

    // A source that does not load, and one without a name, are refused with the sandbox's reason.
    let (st, v) = call(
        &app,
        "POST",
        &format!("{P}/rules"),
        json!({"source": "export default {"}),
    )
    .await;
    assert_eq!(st, 400, "{v}");
    assert!(v["error"].is_string());
    let (st, v) = call(
        &app,
        "POST",
        &format!("{P}/rules"),
        json!({"source": "export default { check(ctx) {} }"}),
    )
    .await;
    assert_eq!(st, 400);
    assert!(v["error"]
        .as_str()
        .unwrap()
        .contains("give the rule a name"));

    let src = "export default { name: 'Adds', check(ctx) { const t = ctx.trades[ctx.trades.length - 5]; ctx.alert(`${ctx.trades.length} ${t.adds}/${t.addsToLoser} ${ctx.trades[ctx.trades.length - 1].adds}`, { key: 'k' }) } }";
    let (st, v) = call(
        &app,
        "POST",
        &format!("{P}/rules"),
        json!({"source": src, "enabled": true}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["name"], "Adds");
    assert_eq!(v["enabled"], true);
    let id = v["id"].as_i64().unwrap();
    assert!(id > 0);

    // Edit: switch off (failures reset), new source (name follows), forget the memory.
    sqlx::query("UPDATE custom_rules SET failures = 4, state = '{\"x\":1}'")
        .execute(tk.pool())
        .await
        .unwrap();
    let (st, v) = call(
        &app,
        "PUT",
        &format!("{P}/rules/{id}"),
        json!({"enabled": false}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["enabled"], false);
    assert_eq!(v["failures"], 4, "only switching on clears the failures");
    let (_, v) = call(
        &app,
        "PUT",
        &format!("{P}/rules/{id}"),
        json!({"source": src.replace("'Adds'", "'Adds 2'"), "reset_state": true}),
    )
    .await;
    assert_eq!(v["name"], "Adds 2");
    assert_eq!(v["failures"], 0);
    let state: String = sqlx::query_scalar("SELECT state FROM custom_rules WHERE id = ?")
        .bind(id)
        .fetch_one(tk.pool())
        .await
        .unwrap();
    assert_eq!(state, "{}");
    let (st, _) = call(
        &app,
        "PUT",
        &format!("{P}/rules/999"),
        json!({"enabled": true}),
    )
    .await;
    assert_eq!(st, 404);

    // The replay test: every trade (more than one store answer), oldest first, with the add counts the store
    // knows (every tenth trade here) and none where it does not.
    let (st, v) = call(
        &app,
        "POST",
        &format!("{P}/test"),
        json!({"source": src, "days": 1}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["name"], "Adds");
    assert_eq!(v["now"][0]["text"], format!("{HISTORY} 3/2 null"), "{v}");
    let (st, v) = call(
        &app,
        "POST",
        &format!("{P}/test"),
        json!({"source": "nope("}),
    )
    .await;
    assert_eq!(st, 400, "{v}");

    // The specification for the owner's AI.
    let (st, v) = call(&app, "GET", &format!("{P}/spec"), json!(null)).await;
    assert_eq!(st, 200);
    assert!(v.as_str().unwrap().contains("ctx.alert"));

    let (st, _) = call(&app, "DELETE", &format!("{P}/rules/{id}"), json!(null)).await;
    assert_eq!(st, 204);
    assert_eq!(
        call(&app, "GET", &format!("{P}/rules"), json!(null))
            .await
            .1,
        json!([])
    );

    // Off: the routes are gone.
    tk.disable(ID).await.unwrap();
    assert_eq!(
        call(&app, "GET", &format!("{P}/rules"), json!(null))
            .await
            .0,
        404
    );
}

#[tokio::test]
async fn at_most_fifty_rules() {
    let tk = kernel().await;
    for i in 1..=api::MAX_RULES {
        add(&tk, i, "export default { name: 'x', check() {} }").await;
    }
    tk.enable(ID).await.unwrap();
    let (st, v) = call(
        &tk.router(),
        "POST",
        &format!("{P}/rules"),
        json!({"source": "export default { name: 'y', check() {} }"}),
    )
    .await;
    assert_eq!(st, 400);
    assert_eq!(v["error"], "at most 50 rules");
}

#[tokio::test]
async fn the_test_runs_on_the_last_pass_heard() {
    let tk = kernel().await;
    tk.enable(ID).await.unwrap();
    let src = "export default { name: 'Now', check(ctx) { if (!ctx.replay) for (const p of ctx.positions) ctx.alert(`${p.symbol} ${p.qty} ${p.accountLabel}`) } }";
    // No pass yet, no monitor view: no positions.
    let (_, v) = call(
        &tk.router(),
        "POST",
        &format!("{P}/test"),
        json!({"source": src, "days": 1}),
    )
    .await;
    assert_eq!(v["now"], json!([]), "{v}");
    broken_after(&tk, pass(1_000)).await;
    let (_, v) = call(
        &tk.router(),
        "POST",
        &format!("{P}/test"),
        json!({"source": src, "days": 1}),
    )
    .await;
    assert_eq!(v["now"][0]["text"], "BTC-USDT-SWAP 2 Main", "{v}");
}

#[tokio::test]
async fn live_runs_see_the_add_counts() {
    let tk = kernel().await;
    add(
        &tk,
        7,
        "export default { name: 'A', check(ctx) { const n = ctx.trades.length; ctx.alert(`${n} ${ctx.trades[n - 5].adds}/${ctx.trades[n - 5].addsToLoser} ${ctx.trades[n - 1].addsToLoser}`, { key: 'a' }) } }",
    )
    .await;
    tk.enable(ID).await.unwrap();
    let e = broken_after(&tk, pass(1_000)).await;
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!(e[0]["params"]["text"], format!("{LIVE_TRADES} 3/2 null"));
}
