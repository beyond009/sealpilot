//! THE ADAPTER: the only file of the golden harness that knows where the trading core lives.
//!
//! Every function here maps fixture inputs to outputs by calling today's entry points (the web API, `sync`,
//! `bench`, `monitor`, the exchange stream parsers, `sealpilot_core`). When the core moves into plugins, change
//! the bodies of these functions to call the plugins' entry points and keep the signatures; `mod.rs`, the mock
//! exchange and the fixtures stay as they are. See docs/rfc/notes/golden-trading.md.

use super::Harness;
use crate::AppState;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use sealpilot_exchange::stream::Event;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

type FillRow = (
    String,
    String,
    i64,
    String,
    String,
    f64,
    f64,
    f64,
    f64,
    bool,
    String,
);
type BenchRow = (i64, String, Option<f64>, i64, Option<String>, i64);
type CoverRow = (
    i64,
    String,
    String,
    String,
    i64,
    i64,
    Option<i64>,
    i64,
    Option<f64>,
);

/// Build the app on an empty database, with the exchanges' hosts pointing at the mock.
pub async fn start(dir: &std::path::Path, mock_url: &str) -> Arc<AppState> {
    let db = crate::open_db(&dir.join("golden.db")).await.unwrap();
    let state = crate::build_state(
        db,
        crate::crypto::Sealer::new(&[7; 32]),
        false,
        Some("golden-setup".into()),
        dir.to_path_buf(),
    )
    .await
    .unwrap();
    // The exchange plugins reach the exchanges through the kernel's egress: send their hosts to the mock.
    state.plug.exchange_mock.set(mock_url.to_string()).unwrap();
    crate::plug::ready(&state).await;
    // As main does: the rules engines' alerts are stored and sent by the rule sink.
    crate::plug::rules_sink::spawn(state.clone());
    state
}

pub fn router(state: &Arc<AppState>) -> axum::Router {
    crate::router(state.clone())
}

/// One API call as the browser makes it; returns (status, JSON body).
pub async fn call(h: &Harness, method: &str, uri: &str, body: Option<Value>) -> (u16, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(c) = &h.cookie {
        req = req.header("cookie", c);
    }
    let req = match body {
        Some(b) => req
            .header("content-type", "application/json")
            .body(Body::from(b.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let res = h.app.clone().oneshot(req).await.unwrap();
    let status = res.status().as_u16();
    let cookie = res
        .headers()
        .get("set-cookie")
        .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_string());
    let bytes = axum::body::to_bytes(res.into_body(), 64 << 20)
        .await
        .unwrap();
    let mut v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if let Some(c) = cookie {
        v = json!({"__cookie": c, "body": v});
    }
    (status, v)
}

/// First-run setup; returns the session cookie.
pub async fn login(h: &Harness) -> String {
    let (st, v) = call(
        h,
        "POST",
        "/api/setup",
        Some(json!({"setup_token": "golden-setup", "password": "golden password"})),
    )
    .await;
    assert_eq!(st, 200, "setup: {v}");
    v["__cookie"].as_str().unwrap().to_string()
}

/// Wait until no account sync is running (syncs are spawned by adding accounts and by the monitor).
pub async fn wait_syncs(h: &Harness) {
    let sync = h
        .state
        .kernel
        .service::<dyn sealpilot_kernel::exchange::HistorySync>()
        .expect("sync.history runs");
    for _ in 0..6000 {
        let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM accounts")
            .fetch_all(&h.state.db)
            .await
            .unwrap();
        if ids.iter().all(|id| !sync.running(*id).0) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("syncs did not finish");
}

/// Add an account as the Accounts page does (the key check runs against the mock), then let its first sync finish.
pub async fn add_account(h: &Harness, body: &Value) -> Value {
    let (st, v) = call(h, "POST", "/api/accounts", Some(body.clone())).await;
    json!({"status": st, "body": v})
}

pub async fn put_rules(h: &Harness, rules: &Value) -> Value {
    let (st, v) = call(h, "PUT", "/api/settings/rules", Some(rules.clone())).await;
    json!({"status": st, "body": v})
}

/// A notification channel that delivers to the mock, so every alert and prompt text is recorded.
pub async fn add_channel(h: &Harness, url: &str) {
    // notify.discord sends to discord.com only; in tests that host goes to the mock (plug::tests_net).
    let path = reqwest::Url::parse(url).unwrap().path().to_string();
    let cfg = sealpilot_notify::ChannelConfig::Discord {
        webhook_url: format!("https://discord.com{path}"),
    };
    let plain = serde_json::to_vec(&cfg).unwrap();
    let id = sqlx::query("INSERT INTO channels (kind, label, enabled, secret, created_at) VALUES ('discord', 'golden', 1, '', 0)")
        .execute(&h.state.db)
        .await
        .unwrap()
        .last_insert_rowid();
    let sealed = h
        .state
        .sealer
        .seal(&format!("channel:{id}"), &plain)
        .unwrap();
    sqlx::query("UPDATE channels SET secret = ? WHERE id = ?")
        .bind(sealed)
        .bind(id)
        .execute(&h.state.db)
        .await
        .unwrap();
    // The notify.* plugins serve the channel rows; tell them a row was written (as the Channels page does).
    crate::alert_sink::changed(&h.state, "channels").await;
}

pub async fn add_custom_rule(h: &Harness, source: &str) -> Value {
    let (st, v) = call(
        h,
        "POST",
        "/api/custom-rules",
        Some(json!({"source": source, "enabled": true})),
    )
    .await;
    json!({"status": st, "name": v["name"], "error": v["error"]})
}

pub async fn get(h: &Harness, uri: &str) -> Value {
    let (st, v) = call(h, "GET", uri, None).await;
    assert_eq!(st, 200, "GET {uri}: {v}");
    v
}

/// What history sync stored for one account: parsed fills, income and the round trips.
pub async fn history(h: &Harness, account: i64) -> Value {
    let fills: Vec<FillRow> =
        sqlx::query_as("SELECT inst, trade_id, ts, side, pos_side, px, qty, fee, realized, maker, order_id FROM fills WHERE account_id = ? ORDER BY ts, inst, trade_id")
            .bind(account)
            .fetch_all(&h.state.db)
            .await
            .unwrap();
    let income: Vec<(i64, String, String, f64, String)> = sqlx::query_as(
        "SELECT ts, kind, inst, amount, tx_id FROM income WHERE account_id = ? ORDER BY ts, kind, inst, tx_id",
    )
    .bind(account)
    .fetch_all(&h.state.db)
    .await
    .unwrap();
    let trips: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT key, source, data FROM trips WHERE account_id = ? ORDER BY opened_ms, closed_ms, key",
    )
    .bind(account)
    .fetch_all(&h.state.db)
    .await
    .unwrap();
    json!({
        "fills": fills.into_iter().map(|(inst, id, ts, side, pos, px, qty, fee, realized, maker, order)| json!({
            "inst": inst, "trade_id": id, "ts": ts, "side": side, "pos_side": pos, "px": px, "qty": qty,
            "fee": fee, "realized": realized, "maker": maker, "order_id": order,
        })).collect::<Vec<_>>(),
        "income": income.into_iter().map(|(ts, kind, inst, amount, tx)| json!({
            "ts": ts, "kind": kind, "inst": inst, "amount": amount, "tx_id": tx,
        })).collect::<Vec<_>>(),
        "trips": trips.into_iter().map(|(key, source, data)| json!({
            "key": key, "source": source, "trip": serde_json::from_str::<Value>(&data).unwrap(),
        })).collect::<Vec<_>>(),
    })
}

/// Every trip, as `(account, key)`.
pub async fn trip_keys(h: &Harness) -> Vec<(i64, String)> {
    sqlx::query_as("SELECT account_id, key FROM trips ORDER BY account_id, opened_ms, key")
        .fetch_all(&h.state.db)
        .await
        .unwrap()
}

/// The grouped figures the AI tools and MCP read (`sealpilot_core::query`), for every grouping, plus streaks.
pub async fn groups(h: &Harness, tz: i32) -> Value {
    use sealpilot_core::history::tag_rules;
    use sealpilot_core::query::{group, streaks, GROUP_BY};
    let rules = crate::api::load_rules(&h.state).await.unwrap();
    let all = crate::sync::load_all_trips(&h.state).await.unwrap();
    let refs: Vec<&sealpilot_core::Trip> = all.iter().map(|(_, t)| t).collect();
    let tags = tag_rules(&refs, &rules, tz);
    let rows: Vec<(i64, &sealpilot_core::Trip, &[&str])> = all
        .iter()
        .zip(&tags)
        .map(|((a, t), tg)| (*a, t, tg.as_slice()))
        .collect();
    let mut out = serde_json::Map::new();
    for by in GROUP_BY {
        out.insert(by.to_string(), json!(group(&rows, by, tz).unwrap()));
    }
    let (win, loss) = streaks(&refs);
    out.insert("streaks".into(), json!({"wins": win, "losses": loss}));
    Value::Object(out)
}

/// Import Binance history files through the Import page's endpoint (multipart).
pub async fn import_files(h: &Harness, account: i64, files: &[(String, Vec<u8>)]) -> Value {
    let boundary = "golden-boundary";
    let mut body = Vec::new();
    for (name, bytes) in files {
        body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: text/csv\r\n\r\n").as_bytes());
        body.extend(bytes);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{boundary}--\r\n").as_bytes());
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/accounts/{account}/import"))
        .header("cookie", h.cookie.clone().unwrap())
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap();
    let res = h.app.clone().oneshot(req).await.unwrap();
    let st = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    serde_json::from_slice(&bytes).unwrap()
}

pub async fn create_trial(h: &Harness, spec: &Value) -> Value {
    let (st, v) = call(h, "POST", "/api/trial", Some(spec.clone())).await;
    json!({"status": st, "body": v})
}

pub async fn end_trial(h: &Harness, id: i64) -> Value {
    let (st, v) = call(h, "POST", &format!("/api/trial/{id}/end"), None).await;
    json!({"status": st, "body": v})
}

/// One pass of the random-entry benchmark (candles come from the mock's OKX market).
pub async fn bench_pass(h: &Harness) {
    // sealpilot.bench's "compare now": one pass, as its background job runs it.
    let (st, v) = call(
        h,
        "POST",
        "/api/p/sealpilot.bench/rpc/pass",
        Some(json!({})),
    )
    .await;
    assert_eq!(st, 200, "bench pass: {v}");
}

pub async fn bench_rows(h: &Harness) -> Value {
    let rows: Vec<BenchRow> = sqlx::query_as(
        "SELECT account_id, trip_key, control, bar_ms, note, computed_at FROM trade_benchmarks ORDER BY account_id, trip_key",
    )
    .fetch_all(&h.state.db)
    .await
    .unwrap();
    json!(rows
        .into_iter()
        .map(|(a, k, c, bar, note, at)| json!({"account": a, "key": k, "control": c, "bar_ms": bar, "note": note, "computed_at": at}))
        .collect::<Vec<_>>())
}

/// One poll of the live monitor: read every account, check the rules, settle closed positions, alert.
pub async fn monitor_check(h: &Harness) -> Value {
    match crate::monitor::check(&h.state).await {
        Ok(()) => Value::Null,
        Err(e) => json!(format!("{e:#}")),
    }
}

/// A raw private-stream message, parsed by the venue's parser and handed to the monitor's event path.
pub async fn stream_message(
    h: &Harness,
    account: i64,
    label: &str,
    venue: &str,
    raw: &Value,
) -> Value {
    use sealpilot_exchange::{bybit, gate, hyperliquid, stream};
    let parsed: Result<Vec<Event>, String> = match venue {
        "okx" => Ok(stream::okx_events(raw)),
        "binance" => stream::binance_events(raw).map_err(|e| e.to_string()),
        "bybit" => Ok(bybit::bybit_events(raw)),
        "gate" => {
            // Gate's contract sizes, from the mock, as exchange.gate reads them.
            let mut c = sealpilot_exchange::Client::new();
            c.gate_base = h.state.plug.exchange_mock.get().unwrap().clone();
            let m = c.gate_multipliers().await.unwrap();
            Ok(gate::gate_events(raw, &m))
        }
        "hyperliquid" => Ok(hyperliquid::hl_events(raw)),
        v => panic!("unknown venue {v}"),
    };
    match parsed {
        Err(e) => json!({"error": e}),
        Ok(events) => {
            let shown: Vec<Value> = events.iter().map(event_json).collect();
            for e in events {
                crate::monitor::golden_on_event(&h.state, account, label, e).await;
            }
            json!({"events": shown})
        }
    }
}

fn event_json(e: &Event) -> Value {
    match e {
        Event::Order(o) => json!({"order": {
            "ts": o.ts, "inst": o.inst, "side": o.side, "status": o.status, "kind": o.kind, "px": o.px,
            "qty": o.qty, "filled": o.filled, "avg": o.avg, "reduce_only": o.reduce_only, "pnl": o.pnl,
            "liquidation": o.liquidation, "id": o.id,
        }}),
        Event::Position(p) => json!({"position": {
            "inst": p.inst,
            "dir": p.dir.map(|d| if d == sealpilot_core::Dir::Long { "long" } else { "short" }),
            "one_way": p.one_way,
            "qty": p.qty,
            "entry": p.entry,
            "mark": p.mark,
            "upl": p.upl,
            "notional": p.notional,
            "opened_ms": p.opened_ms,
        }}),
        Event::AlgoChanged => json!("algo_changed"),
        Event::AccountChanged => json!("account_changed"),
        Event::NearLiquidation { inst, mark, liq } => {
            json!({"near_liquidation": {"inst": inst, "mark": mark, "liq": liq}})
        }
        Event::RiskLevel(l) => json!({"risk_level": l}),
    }
}

/// What the monitor left behind: alerts stored after `after_id`, its saved state and the stop timing records.
pub async fn monitor_state(h: &Harness, after_id: i64) -> (Value, i64) {
    let alerts: Vec<(i64, i64, String, String, String, String)> = sqlx::query_as(
        "SELECT id, ts, rule, key, message, text FROM alerts WHERE id > ? ORDER BY id",
    )
    .bind(after_id)
    .fetch_all(&h.state.db)
    .await
    .unwrap();
    let last = alerts.last().map(|a| a.0).unwrap_or(after_id);
    let live_state: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'live_state'")
            .fetch_optional(&h.state.db)
            .await
            .unwrap();
    // The rules' memory moved into the plugins' storage (rules.core: sent keys, last win, daily stop;
    // rules.custom: its sent keys; sealpilot.trial: equity-floor reminders): shown as the monitor's state, as before.
    let live_state = live_state.map(|ls| {
        let v: Value = serde_json::from_str(&ls).unwrap();
        let kv = |plugin: &str, key: &str| {
            let (plugin, key) = (plugin.to_string(), key.to_string());
            async move {
                sqlx::query_scalar::<_, String>(
                    "SELECT value FROM kernel_kv WHERE plugin = ? AND key = ?",
                )
                .bind(plugin)
                .bind(key)
                .fetch_optional(&h.state.db)
                .await
                .unwrap()
                .map(|s| serde_json::from_str::<Value>(&s).unwrap())
            }
        };
        (v, kv)
    });
    let live_state = match live_state {
        None => None,
        Some((mut v, kv)) => {
            let core = kv("rules.core", "state").await;
            let custom = kv("rules.custom", "sent").await;
            let sent = v["sent"].as_object_mut().unwrap();
            for (k, t) in core
                .as_ref()
                .and_then(|c| c["sent"].as_object())
                .into_iter()
                .chain(custom.as_ref().and_then(Value::as_object))
                .flatten()
            {
                sent.insert(k.clone(), t.clone());
            }
            // sealpilot.trial's equity-floor reminders (`floor_sent/<account>`).
            let floor: Vec<(String, String)> = sqlx::query_as(
                "SELECT key, value FROM kernel_kv WHERE plugin = 'sealpilot.trial' AND key LIKE 'floor_sent/%'",
            )
            .fetch_all(&h.state.db)
            .await
            .unwrap();
            for (k, t) in floor {
                sent.insert(
                    format!("equity_floor|{}", &k["floor_sent/".len()..]),
                    serde_json::from_str(&t).unwrap(),
                );
            }
            if let Some(c) = &core {
                v["last_win"] = c["last_win"].clone();
                v["day_stop_hit"] = c["day_stop_hit"].clone();
            }
            Some(v.to_string())
        }
    };
    let cover: Vec<CoverRow> =
        sqlx::query_as("SELECT account_id, inst, base, dir, opened_ms, first_seen, first_full_ms, closed_ms, first_stop_px FROM trip_stop_cover ORDER BY account_id, inst, dir, opened_ms")
            .fetch_all(&h.state.db)
            .await
            .unwrap();
    (
        json!({
            "alerts": alerts.into_iter().map(|(_, ts, rule, key, message, text)| json!({
                "ts": ts, "rule": rule, "key": key,
                "message": serde_json::from_str::<Value>(&message).unwrap_or(Value::Null), "text": text,
            })).collect::<Vec<_>>(),
            "live_state": live_state.map(|s| serde_json::from_str::<Value>(&s).unwrap()),
            "stop_cover": cover.into_iter().map(|(a, inst, base, dir, opened, seen, full, closed, px)| json!({
                "account": a, "inst": inst, "base": base, "dir": dir, "opened_ms": opened, "first_seen": seen,
                "first_full_ms": full, "closed_ms": closed, "first_stop_px": px,
            })).collect::<Vec<_>>(),
        }),
        last,
    )
}
