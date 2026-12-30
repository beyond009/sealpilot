//! Kernel wiring tests for `sealpilot.price-alerts`:
//! CRUD & validation, one-shot `mark_stream` trigger & re-arm, repeat cooldown,
//! `live.pass@1` fallback for exchanges without `mark_stream`, and hot disable/enable.

use std::cell::Cell;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use sealpilot_kernel::events::{Dir, LivePass};
use sealpilot_kernel::exchange::{
    AccountView, AdapterError, CloseResult, ExPosition, ExchangeAccount, ExchangeAdapter,
    HistoryBatch, HistoryCursor, KeyCheck, MarkPrice, StreamEvent,
};
use sealpilot_kernel::testing::{test_kernel, TestKernel};
use sealpilot_kernel::{
    AccountInfo, AccountStore, FillQuery, FillRecord, LivePosition, Locale, Notification,
    NotifyChannel, PluginState, Result, TradeQuery, TradeStore, TripRecord,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tower::ServiceExt;

const ID: &str = "sealpilot.price-alerts";

// Each current-thread test runtime advances its own clock.
thread_local! { static NOW_MS: Cell<i64> = const { Cell::new(1_700_000_000_000) }; }

fn test_clock() -> i64 {
    NOW_MS.get()
}

#[derive(Clone, Default)]
struct FakeLocale {
    lang: Arc<Mutex<String>>,
}

#[async_trait]
impl Locale for FakeLocale {
    async fn tz_offset_min(&self) -> i32 {
        480
    }
    async fn tz_name(&self) -> String {
        "Asia/Shanghai".into()
    }
    async fn lang(&self) -> String {
        self.lang.lock().unwrap().clone()
    }
}

#[derive(Clone, Default)]
struct FakeNotifier {
    gate: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>>,
    sent: Arc<Mutex<Vec<Notification>>>,
}

#[async_trait]
impl NotifyChannel for FakeNotifier {
    async fn send(&self, n: &Notification) -> Result<()> {
        let gate = self.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        self.sent.lock().unwrap().push(n.clone());
        Ok(())
    }
}

struct FakeExchange {
    name: &'static str,
    supports_mark: bool,
    feed_tx: Arc<Mutex<Option<mpsc::Sender<MarkPrice>>>>,
    subscribed: Arc<Mutex<Vec<Vec<String>>>>,
}

impl FakeExchange {
    fn new(name: &'static str, supports_mark: bool) -> Self {
        Self {
            name,
            supports_mark,
            feed_tx: Arc::new(Mutex::new(None)),
            subscribed: Arc::new(Mutex::new(Vec::new())),
        }
    }

    async fn push(&self, inst: &str, mark: f64) -> bool {
        let tx = self.feed_tx.lock().unwrap().clone();
        if let Some(tx) = tx {
            tx.send(MarkPrice {
                inst: inst.into(),
                mark,
            })
            .await
            .is_ok()
        } else {
            false
        }
    }
}

#[async_trait]
impl ExchangeAdapter for FakeExchange {
    fn exchange(&self) -> &str {
        self.name
    }
    async fn check_key(&self, _: &ExchangeAccount) -> Result<KeyCheck> {
        unreachable!()
    }
    async fn view(&self, _: &ExchangeAccount) -> Result<AccountView> {
        Ok(AccountView::default())
    }
    async fn realized_since(&self, _: &ExchangeAccount, _: i64, _: i64) -> Result<f64> {
        Ok(0.0)
    }
    async fn close_result(
        &self,
        _: &ExchangeAccount,
        _: &str,
        _: Dir,
        _: i64,
        _: i64,
    ) -> Result<Option<CloseResult>> {
        Ok(None)
    }
    fn streams(&self, _: &ExchangeAccount) -> usize {
        0
    }
    async fn stream(
        &self,
        _: &ExchangeAccount,
        _: usize,
        _: mpsc::Sender<StreamEvent>,
    ) -> Result<()> {
        Ok(())
    }
    async fn history(&self, _: &ExchangeAccount, _: &HistoryCursor) -> Result<HistoryBatch> {
        Ok(HistoryBatch::default())
    }
    async fn mark_stream(&self, insts: Vec<String>, tx: mpsc::Sender<MarkPrice>) -> Result<()> {
        let refused = insts.iter().any(|s| s == "BAD");
        self.subscribed.lock().unwrap().push(insts);
        if refused {
            return Err(AdapterError::Refused("bad instrument".into()).into());
        }
        if !self.supports_mark {
            return Err(AdapterError::Unsupported("mark_stream".into()).into());
        }
        *self.feed_tx.lock().unwrap() = Some(tx.clone());
        // Stay alive until the plugin drops its receiver.
        tx.closed().await;
        Ok(())
    }
}

struct FakeAccounts;

#[async_trait]
impl AccountStore for FakeAccounts {
    async fn accounts(&self) -> Result<Vec<AccountInfo>> {
        Ok(vec![
            AccountInfo {
                id: 1,
                exchange: "okx".into(),
                kind: "okx".into(),
                label: "OKX".into(),
            },
            AccountInfo {
                id: 2,
                exchange: "tastytrade".into(),
                kind: "tastytrade".into(),
                label: "Tasty".into(),
            },
        ])
    }
}

struct FakeTrades;

#[async_trait]
impl TradeStore for FakeTrades {
    async fn trips(&self, _: &TradeQuery) -> Result<Vec<TripRecord>> {
        Ok(Vec::new())
    }
    async fn fills(&self, _: &FillQuery) -> Result<Vec<FillRecord>> {
        Ok(Vec::new())
    }
    async fn live(&self, _: &[i64]) -> Result<Vec<LivePosition>> {
        Ok(vec![LivePosition {
            account: 1,
            account_label: "OKX".into(),
            key: "1|BTC-USDT-SWAP|long".into(),
            inst: "BTC-USDT-SWAP".into(),
            base: "BTC".into(),
            dir: Dir::Long,
            qty: 0.1,
            avg_px: 95_000.0,
            upl: 100.0,
            notional: 9_600.0,
            leverage: Some(5.0),
            opened_ms: Some(1_699_999_000_000),
        }])
    }
}

struct Harness {
    tk: TestKernel,
    okx: Arc<FakeExchange>,
    notifier: FakeNotifier,
    locale: FakeLocale,
}

async fn setup() -> Harness {
    let okx = Arc::new(FakeExchange::new("okx", true));
    let tasty = Arc::new(FakeExchange::new("tastytrade", false));
    let notifier = FakeNotifier::default();
    let locale = FakeLocale {
        lang: Arc::new(Mutex::new("zh".into())),
    };

    let tk = test_kernel()
        .plugin(sealpilot_plugin_price_alerts::plugin())
        .accounts(Arc::new(FakeAccounts))
        .trades(Arc::new(FakeTrades))
        .clock(test_clock)
        .autostart(false)
        .start()
        .await
        .unwrap();

    tk.kernel
        .provide::<dyn Locale>("default", Arc::new(locale.clone()))
        .unwrap();
    tk.kernel
        .provide::<dyn NotifyChannel>("test", Arc::new(notifier.clone()))
        .unwrap();
    tk.kernel
        .provide::<dyn ExchangeAdapter>("okx", okx.clone())
        .unwrap();
    tk.kernel
        .provide::<dyn ExchangeAdapter>("tastytrade", tasty)
        .unwrap();

    tk.enable(ID).await.unwrap();
    tk.settle().await;
    assert_eq!(tk.state_of(ID), Some(PluginState::Active));

    Harness {
        tk,
        okx,
        notifier,
        locale,
    }
}

async fn req_json(tk: &TestKernel, method: &str, uri: &str, body: Option<Value>) -> (u16, Value) {
    let builder = Request::builder().method(method).uri(uri);
    let req = match body {
        Some(v) => builder
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let res = tk.router().oneshot(req).await.unwrap();
    let st = res.status().as_u16();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn wait_for(mut cond: impl FnMut() -> bool) {
    for _ in 0..60 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("condition not met in time");
}

#[tokio::test]
async fn crud_validation_and_suggestions() {
    let h = setup().await;

    let (st, list) = req_json(&h.tk, "GET", "/api/p/sealpilot.price-alerts/alerts", None).await;
    assert_eq!(st, 200);
    assert_eq!(list["alerts"].as_array().unwrap().len(), 0);
    assert_eq!(list["suggestions"][0]["inst"], "BTC-USDT-SWAP");
    assert_eq!(list["suggestions"][0]["source"], "position");
    assert_eq!(list["exchanges"].as_array().unwrap().len(), 2);

    // Invalid inputs -> 400
    for bad in [
        json!({"exchange": "okx", "inst": "BTC-USDT-SWAP", "direction": "sideways", "target_px": 100.0}),
        json!({"exchange": "okx", "inst": "BTC-USDT-SWAP", "direction": "above", "target_px": -1.0}),
        json!({"exchange": "okx", "inst": "BTC USDT", "direction": "above", "target_px": 100.0}),
        json!({"exchange": "okx", "inst": "BTC-USDT-SWAP", "direction": "above", "target_px": 100.0, "cooldown_min": 0}),
    ] {
        let (st, _) = req_json(
            &h.tk,
            "POST",
            "/api/p/sealpilot.price-alerts/alerts",
            Some(bad),
        )
        .await;
        assert_eq!(st, 400);
    }

    // OKX symbols are ASCII uppercase.
    let (st, created) = req_json(
        &h.tk,
        "POST",
        "/api/p/sealpilot.price-alerts/alerts",
        Some(json!({
            "exchange": "OKX",
            "inst": "kPEPE",
            "direction": "above",
            "target_px": 0.025,
            "note": "watch breakout"
        })),
    )
    .await;
    assert_eq!(st, 201, "body: {created}");
    let id = created["id"].as_i64().unwrap();
    assert_eq!(created["exchange"], "okx");
    assert_eq!(created["inst"], "KPEPE");
    assert_eq!(created["enabled"], true);

    // Update
    let (st, updated) = req_json(
        &h.tk,
        "PUT",
        &format!("/api/p/sealpilot.price-alerts/alerts/{id}"),
        Some(json!({"target_px": 0.03, "enabled": false})),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(updated["target_px"], 0.03);
    assert_eq!(updated["enabled"], false);

    // Delete & 404
    let (st, _) = req_json(
        &h.tk,
        "DELETE",
        &format!("/api/p/sealpilot.price-alerts/alerts/{id}"),
        None,
    )
    .await;
    assert_eq!(st, 200);
    let (st, _) = req_json(
        &h.tk,
        "DELETE",
        &format!("/api/p/sealpilot.price-alerts/alerts/{id}"),
        None,
    )
    .await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn mark_stream_triggers_once_rearm_and_repeat_cooldown() {
    let h = setup().await;

    // 1. One-shot above alert on OKX
    let (st, created) = req_json(
        &h.tk,
        "POST",
        "/api/p/sealpilot.price-alerts/alerts",
        Some(json!({
            "exchange": "okx",
            "inst": "BTC-USDT-SWAP",
            "direction": "above",
            "target_px": 100_000.0,
            "mode": "once",
            "note": "take profit"
        })),
    )
    .await;
    assert_eq!(st, 201);
    let once_id = created["id"].as_i64().unwrap();

    wait_for(|| {
        h.okx
            .feed_tx
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|tx| !tx.is_closed())
    })
    .await;
    assert!(h.okx.push("BTC-USDT-SWAP", 99_900.0).await);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(h.notifier.sent.lock().unwrap().len(), 0);

    // Crossing above fires once and disables itself.
    assert!(h.okx.push("BTC-USDT-SWAP", 100_120.5).await);
    wait_for(|| h.notifier.sent.lock().unwrap().len() == 1).await;
    {
        let sent = h.notifier.sent.lock().unwrap();
        assert_eq!(sent[0].title, "SealPilot · 价格报警");
        assert!(sent[0].body.contains("涨破 100,000"));
        assert!(sent[0].body.contains("take profit"));
    }

    // Further ticks do not re-fire while disabled.
    let _ = h.okx.push("BTC-USDT-SWAP", 101_000.0).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(h.notifier.sent.lock().unwrap().len(), 1);

    // Switch locale to English and re-arm the alert.
    *h.locale.lang.lock().unwrap() = "en".into();
    let (st, _) = req_json(
        &h.tk,
        "PUT",
        &format!("/api/p/sealpilot.price-alerts/alerts/{once_id}"),
        Some(json!({"enabled": true})),
    )
    .await;
    assert_eq!(st, 200);
    wait_for(|| {
        h.okx
            .feed_tx
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|tx| !tx.is_closed())
    })
    .await;
    assert!(h.okx.push("BTC-USDT-SWAP", 100_500.0).await);
    wait_for(|| h.notifier.sent.lock().unwrap().len() == 2).await;
    assert!(h.notifier.sent.lock().unwrap()[1]
        .body
        .contains("crossed above 100,000"));

    // 2. Repeat-mode below alert respects cooldown_min.
    let (st, _) = req_json(
        &h.tk,
        "POST",
        "/api/p/sealpilot.price-alerts/alerts",
        Some(json!({
            "exchange": "okx",
            "inst": "ETH-USDT-SWAP",
            "direction": "below",
            "target_px": 3_000.0,
            "mode": "repeat",
            "cooldown_min": 5
        })),
    )
    .await;
    assert_eq!(st, 201);
    wait_for(|| {
        h.okx
            .subscribed
            .lock()
            .unwrap()
            .last()
            .is_some_and(|v| v.contains(&"ETH-USDT-SWAP".to_string()))
    })
    .await;

    assert!(h.okx.push("ETH-USDT-SWAP", 2_950.0).await);
    wait_for(|| h.notifier.sent.lock().unwrap().len() == 3).await;

    // Inside cooldown window -> suppressed.
    NOW_MS.set(test_clock() + 2 * 60_000);
    assert!(h.okx.push("ETH-USDT-SWAP", 2_900.0).await);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(h.notifier.sent.lock().unwrap().len(), 3);

    // Past cooldown window -> fires again.
    NOW_MS.set(test_clock() + 4 * 60_000);
    assert!(h.okx.push("ETH-USDT-SWAP", 2_880.0).await);
    wait_for(|| h.notifier.sent.lock().unwrap().len() == 4).await;

    let (st, state) = req_json(&h.tk, "GET", "/api/p/sealpilot.price-alerts/alerts", None).await;
    assert_eq!(st, 200);
    assert_eq!(state["history"].as_array().unwrap().len(), 4);
}

#[tokio::test]
async fn live_pass_fallback_and_hot_toggle() {
    let h = setup().await;

    let (st, created) = req_json(
        &h.tk,
        "POST",
        "/api/p/sealpilot.price-alerts/alerts",
        Some(json!({
            "exchange": "tastytrade",
            "inst": "SPY",
            "direction": "above",
            "target_px": 600.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    let id = created["id"].as_i64().unwrap();

    // Wait briefly for stream reconciler to classify tastytrade as pass_only.
    tokio::time::sleep(Duration::from_millis(80)).await;

    NOW_MS.set(test_clock() + 31_000);
    emit_pass(&h, 2, "SPY", test_clock() - 31_000).await;
    emit_pass(&h, 2, "SPY", 0).await;
    h.tk.settle().await;
    assert!(h.notifier.sent.lock().unwrap().is_empty());
    emit_pass(&h, 2, "SPY", test_clock()).await;

    wait_for(|| h.notifier.sent.lock().unwrap().len() == 1).await;
    let (_, list) = req_json(&h.tk, "GET", "/api/p/sealpilot.price-alerts/alerts", None).await;
    assert_eq!(list["alerts"][0]["id"], id);
    assert_eq!(list["alerts"][0]["enabled"], false);
    assert_eq!(list["alerts"][0]["trigger_count"], 1);

    // Hot disable removes routes; re-enable restores persisted data.
    h.tk.disable(ID).await.unwrap();
    let (st, _) = req_json(&h.tk, "GET", "/api/p/sealpilot.price-alerts/alerts", None).await;
    assert_eq!(st, 404);

    h.tk.enable(ID).await.unwrap();
    let (st, list2) = req_json(&h.tk, "GET", "/api/p/sealpilot.price-alerts/alerts", None).await;
    assert_eq!(st, 200);
    assert_eq!(list2["alerts"].as_array().unwrap().len(), 1);
    assert_eq!(list2["history"].as_array().unwrap().len(), 1);
}

async fn emit_pass(h: &Harness, account: i64, inst: &str, ts: i64) {
    h.tk.kernel
        .parallel(LivePass {
            ts,
            day: 0,
            positions: vec![ExPosition {
                account,
                inst: inst.into(),
                base: "SPY".into(),
                dir: Dir::Long,
                qty: 10.0,
                entry: 590.0,
                mark: 605.25,
                upl: 152.5,
                notional: 6052.5,
                opened_ms: None,
                leverage: None,
                liq_px: None,
            }],
            stops: vec![],
            orders: vec![],
            day_pnl: Default::default(),
            failed: vec![],
            trips: Default::default(),
            opened: vec![],
            closed: vec![],
        })
        .await
        .unwrap();
}

const ALERTS: &str = "/api/p/sealpilot.price-alerts/alerts";

async fn wait_snapshot(h: &Harness, check: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..60 {
        let (status, data) = req_json(&h.tk, "GET", ALERTS, None).await;
        assert_eq!(status, 200);
        if check(&data) {
            return data;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("snapshot condition timed out");
}

#[tokio::test]
async fn canonical_tick_pending_delivery_and_manual_pause() {
    let h = setup().await;
    let binance = Arc::new(FakeExchange::new("binance", true));
    h.tk.kernel
        .provide::<dyn ExchangeAdapter>("binance", binance.clone())
        .unwrap();
    let gate = Arc::new(tokio::sync::Notify::new());
    *h.notifier.gate.lock().unwrap() = Some(gate.clone());
    let (status, a) = req_json(
        &h.tk,
        "POST",
        ALERTS,
        Some(json!({
            "exchange":"binance", "inst":"btcusdt", "direction":"above", "target_px":100
        })),
    )
    .await;
    assert_eq!(status, 201);
    assert_eq!(a["inst"], "BTCUSDT");
    wait_for(|| binance.feed_tx.lock().unwrap().is_some()).await;
    assert!(binance.push("BTCUSDT", 101.0).await);
    let pending = wait_snapshot(&h, |s| s["alerts"][0]["enabled"] == false).await;
    assert_eq!(pending["alerts"][0]["disabled_reason"], "triggered");
    assert_eq!(pending["history"][0]["delivery_error"], "pending");
    assert_eq!(pending["history"][0]["delivered"], 0);
    let uri = format!("{ALERTS}/{}", a["id"]);
    let (_, armed) = req_json(&h.tk, "PUT", &uri, Some(json!({"enabled":true}))).await;
    assert!(armed["disabled_reason"].is_null());
    let (_, paused) = req_json(&h.tk, "PUT", &uri, Some(json!({"enabled":false}))).await;
    assert_eq!(paused["disabled_reason"], "manual");
    assert_eq!(paused["trigger_count"], 1);
    gate.notify_one();
    let done = wait_snapshot(&h, |s| s["history"][0]["delivered"] == 1).await;
    assert_eq!(done["history"][0]["id"], pending["history"][0]["id"]);
    assert!(done["history"][0]["delivery_error"].is_null());
}

#[tokio::test]
async fn isolated_stream_health_and_cached_pass_precedence() {
    let h = setup().await;
    for inst in ["BAD", "btc-usdt-swap"] {
        let (status, _) = req_json(
            &h.tk,
            "POST",
            ALERTS,
            Some(json!({
                "exchange":"okx", "inst":inst, "direction":"above", "target_px":600
            })),
        )
        .await;
        assert_eq!(status, 201);
    }
    wait_for(|| h.okx.feed_tx.lock().unwrap().is_some()).await;
    assert!(h.okx.push("btc-usdt-swap", 500.0).await);
    let live = wait_snapshot(&h, |s| {
        s["inst_streams"]["okx:BAD"]["status"] == "error"
            && s["inst_streams"]["okx:BTC-USDT-SWAP"]["status"] == "live"
            && s["suggestions"][0]["mark"] == 500.0
    })
    .await;
    assert_eq!(live["streams"]["okx"]["status"], "live");
    emit_pass(&h, 1, "btc-usdt-swap", test_clock()).await;
    h.tk.settle().await;
    let (_, snap) = req_json(&h.tk, "GET", ALERTS, None).await;
    assert_eq!(snap["suggestions"][0]["mark"], 500.0);
    assert_eq!(snap["history"], json!([]));
    NOW_MS.set(test_clock() + 120_001);
    let (_, stale) = req_json(&h.tk, "GET", ALERTS, None).await;
    assert!(stale["suggestions"][0]["mark"].is_null());
    assert!(stale["alerts"][0]["current_px"].is_null());
    let uri = format!("{ALERTS}/{}", live["alerts"][0]["id"]);
    req_json(&h.tk, "DELETE", &uri, None).await;
    wait_snapshot(&h, |s| s["inst_streams"]["okx:BTC-USDT-SWAP"].is_null()).await;
}
