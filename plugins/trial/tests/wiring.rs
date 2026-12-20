//! sealpilot.trial and sealpilot.bench on the kernel's test harness: the routes, the events that replace the
//! monitor's calls (live.pass, rule.broken, alert.render, trade.closed, account.event), the report section, the
//! benchmark through egress, and the hot toggle (off: no routes, no services, no slots; the data stays).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use sealpilot_core::settings::RuleSettings;
use sealpilot_core::{Dir, Trip};
use sealpilot_kernel::events::{
    AlertRender, LivePass, LiveTrip, RuleBroken, Severity, TradeClosed,
};
use sealpilot_kernel::exchange::{
    AccountView, CloseResult, ExchangeAccount, ExchangeAdapter, HistoryBatch, HistoryCursor,
    KeyCheck, StreamEvent,
};
use sealpilot_kernel::journal::{AlertQuery, AlertRecord, JournalStore, LiveView, StopRecord};
use sealpilot_kernel::testing::{test_kernel, Reply, TestKernel};
use sealpilot_kernel::{
    AccountInfo, AccountStore, FillQuery, FillRecord, LivePosition, PluginState, ReportSection,
    Result, TradeBench, TradeQuery, TradeStore, TripRecord,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tower::ServiceExt;

const TRIAL: &str = "sealpilot.trial";
const BENCH: &str = "sealpilot.bench";
const DAY: i64 = 86_400_000;
const M: i64 = 60_000;

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn trip(key: &str, opened: i64, net: f64) -> Trip {
    Trip {
        key: key.into(),
        inst: "BTC-USDT-SWAP".into(),
        base: "BTC".into(),
        dir: Dir::Long,
        opened_ms: opened,
        closed_ms: opened + 30 * M,
        entry_px: 100.0,
        exit_px: 101.0,
        max_qty: 1.0,
        notional: 100.0,
        gross: net + 0.1,
        fee: -0.1,
        funding: 0.0,
        net,
        liquidated: false,
        carried: false,
        leverage: None,
        facts: None,
    }
}

/// The app's stores: trips of account 1, the rules, sent alerts, one OKX account.
#[derive(Default)]
struct App {
    trips: Mutex<Vec<(i64, Trip)>>,
    alerts: Mutex<Vec<AlertRecord>>,
}

#[async_trait]
impl TradeStore for App {
    async fn trips(&self, _: &TradeQuery) -> Result<Vec<TripRecord>> {
        Ok(Vec::new())
    }
    async fn fills(&self, _: &FillQuery) -> Result<Vec<FillRecord>> {
        Ok(Vec::new())
    }
    async fn live(&self, _: &[i64]) -> Result<Vec<LivePosition>> {
        Ok(Vec::new())
    }
    async fn trips_json(&self, q: &TradeQuery) -> Result<Vec<(i64, Value)>> {
        Ok(self
            .trips
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, t)| q.from_ms.is_none_or(|f| t.closed_ms >= f))
            .map(|(a, t)| (*a, serde_json::to_value(t).unwrap()))
            .collect())
    }
}

#[async_trait]
impl AccountStore for App {
    async fn accounts(&self) -> Result<Vec<AccountInfo>> {
        Ok(vec![AccountInfo {
            id: 1,
            exchange: "okx".into(),
            kind: "okx".into(),
            label: "Main".into(),
        }])
    }
}

#[async_trait]
impl JournalStore for App {
    async fn stops(&self) -> Result<Vec<StopRecord>> {
        Ok(Vec::new())
    }
    async fn rules(&self) -> Result<Value> {
        let r = RuleSettings {
            remind_min: 60.0,
            ..Default::default()
        };
        Ok(serde_json::to_value(r)?)
    }
    async fn set_rules(&self, r: Value) -> Result<Value> {
        Ok(r)
    }
    async fn alerts(&self, _: &AlertQuery) -> Result<Vec<AlertRecord>> {
        Ok(self.alerts.lock().unwrap().clone())
    }
    async fn set_alert_advice(&self, _: i64, _: &str) -> Result<()> {
        Ok(())
    }
    async fn live(&self) -> Result<Option<LiveView>> {
        Ok(None)
    }
}

/// An OKX adapter that only reports equity.
struct Okx(Mutex<f64>);

#[async_trait]
impl ExchangeAdapter for Okx {
    fn exchange(&self) -> &str {
        "okx"
    }
    async fn check_key(&self, _: &ExchangeAccount) -> Result<KeyCheck> {
        unimplemented!()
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
        _: sealpilot_kernel::events::Dir,
        _: i64,
        _: i64,
    ) -> Result<Option<CloseResult>> {
        Ok(None)
    }
    async fn equity(&self, _: &ExchangeAccount) -> Result<Option<f64>> {
        Ok(Some(*self.0.lock().unwrap()))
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
        unimplemented!()
    }
}

async fn start(app: Arc<App>) -> (TestKernel, Arc<Okx>) {
    let tk = test_kernel()
        .plugin(sealpilot_plugin_trial::plugin())
        .plugin(sealpilot_plugin_bench::plugin())
        .trades(app.clone())
        .accounts(app.clone())
        .journal(app)
        .autostart(false)
        .start()
        .await
        .unwrap();
    // The app's migrations made these before the kernel started; here the test makes them.
    for sql in [
        "CREATE TABLE trial_periods (id INTEGER PRIMARY KEY, account_ids TEXT NOT NULL DEFAULT '[]', start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL, target_trades INTEGER NOT NULL, settings TEXT NOT NULL, status TEXT NOT NULL, created_at INTEGER NOT NULL, ended_at INTEGER, final_card TEXT)",
        "CREATE TABLE trip_stop_cover (account_id INTEGER NOT NULL, inst TEXT NOT NULL, base TEXT NOT NULL, dir TEXT NOT NULL, opened_ms INTEGER NOT NULL, first_seen INTEGER NOT NULL, first_full_ms INTEGER, closed_ms INTEGER NOT NULL, first_stop_px REAL, PRIMARY KEY (account_id, inst, dir, opened_ms))",
        "CREATE TABLE trade_benchmarks (account_id INTEGER NOT NULL, trip_key TEXT NOT NULL, control REAL, bar_ms INTEGER NOT NULL, note TEXT, computed_at INTEGER NOT NULL, PRIMARY KEY (account_id, trip_key))",
        "CREATE TABLE candle_cache (inst TEXT NOT NULL, bar_ms INTEGER NOT NULL, ts INTEGER NOT NULL, open REAL NOT NULL, high REAL NOT NULL, low REAL NOT NULL, close REAL NOT NULL, PRIMARY KEY (inst, bar_ms, ts))",
    ] {
        sqlx::query(sql).execute(tk.pool()).await.unwrap();
    }
    let okx = Arc::new(Okx(Mutex::new(1000.0)));
    tk.provide::<dyn ExchangeAdapter>("okx", okx.clone())
        .unwrap();
    tk.enable(TRIAL).await.unwrap();
    tk.enable(BENCH).await.unwrap();
    tk.settle().await;
    assert_eq!(tk.state_of(TRIAL), Some(PluginState::Active));
    assert_eq!(tk.state_of(BENCH), Some(PluginState::Active));
    (tk, okx)
}

async fn call(tk: &TestKernel, method: &str, uri: &str, body: Option<Value>) -> (u16, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if body.is_some() {
        req = req.header("content-type", "application/json");
    }
    let res = tk
        .router()
        .oneshot(
            req.body(body.map_or(Body::empty(), |b| Body::from(b.to_string())))
                .unwrap(),
        )
        .await
        .unwrap();
    let st = res.status().as_u16();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn count(tk: &TestKernel, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_one(tk.pool())
        .await
        .unwrap()
}

async fn wait_for(tk: &TestKernel, sql: &str, n: i64) -> bool {
    for _ in 0..200 {
        if count(tk, sql).await >= n {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

fn closed_live(opened: i64) -> LiveTrip {
    LiveTrip {
        key: "1|BTC-USDT-SWAP|long".into(),
        account: 1,
        inst: "BTC-USDT-SWAP".into(),
        base: "BTC".into(),
        dir: sealpilot_kernel::events::Dir::Long,
        first_seen: opened + 1000,
        opened_ms: opened,
        entry: 100.0,
        mark: 101.0,
        qty: 1.0,
        upl: 0.0,
        notional: 100.0,
        last_qty: 1.0,
        last_upl: 0.0,
        max_qty: 1.0,
        max_notional: 100.0,
        stop_frac: 1.0,
        stop_loss: 1.0,
        closed_ms: Some(opened + 30 * M),
        first_full_ms: Some(opened + 2 * M),
        first_stop: Some(99.0),
    }
}

#[tokio::test]
async fn trial_routes_events_report_and_bench() {
    let t0 = now();
    let start_ms = t0 - 10 * DAY;
    let app = Arc::new(App::default());
    // One trade old enough for the benchmark, one recent.
    app.trips.lock().unwrap().extend([
        (1, trip("a", start_ms + DAY, 5.0)),
        (1, trip("b", t0 - DAY, -2.0)),
    ]);
    let (tk, okx) = start(app.clone()).await;
    let mut tap = tk.subscribe();

    // Set a period (the old /api/trial shape).
    let (st, v) = call(
        &tk,
        "POST",
        "/api/p/sealpilot.trial/trial",
        Some(json!({"start_ms": start_ms, "end_ms": t0 + 30 * DAY, "target_trades": 50,
            "settings": {"stop_grace_min": 5.0, "min_profit_factor": 1.3, "max_taker_share": 0.5, "min_trades": 30, "equity_floor_usd": 500.0}})),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    let id = v["trial"]["id"].as_i64().unwrap();
    let (st, bad) = call(
        &tk,
        "POST",
        "/api/p/sealpilot.trial/trial",
        Some(json!({"start_ms": 5, "end_ms": 1, "target_trades": 0})),
    )
    .await;
    assert_eq!(st, 400);
    assert_eq!(bad["details"], json!(["end_ms", "target_trades"]));
    let (_, ov) = call(&tk, "GET", "/api/p/sealpilot.trial/trial", None).await;
    assert_eq!(ov["active"]["card"]["trades"], 2);
    assert_eq!(ov["active"]["trips"].as_array().unwrap().len(), 2);

    // Reading the card asked the bench for the counted trades.
    let bench = tk.service::<dyn TradeBench>().unwrap();
    assert!(
        wait_for(&tk, "SELECT COUNT(*) FROM p_sealpilot_bench__queue", 2).await,
        "the trial's trades are queued"
    );

    // live.pass: the closed position's stop timing is kept.
    let opened = start_ms + DAY;
    tk.emit(LivePass {
        ts: t0,
        closed: vec![closed_live(opened)],
        ..Default::default()
    })
    .await
    .unwrap();
    assert!(wait_for(&tk, "SELECT COUNT(*) FROM trip_stop_cover", 1).await);
    let first_full: i64 = sqlx::query_scalar("SELECT first_full_ms FROM trip_stop_cover")
        .fetch_one(tk.pool())
        .await
        .unwrap();
    assert_eq!(first_full, opened + 2 * M);

    // rule.broken, then alert.render numbers broken trial rules once; a reminder is not counted again.
    let k1 = format!("no_stop|1|BTC-USDT-SWAP|long|{opened}");
    tk.emit(RuleBroken {
        account: 1,
        key: None,
        rule_id: "no_stop".into(),
        severity: Severity::Warn,
        message: "No stop".into(),
        alert_key: Some(k1.clone()),
        ts: Some(t0),
        detail: None,
        msg_key: None,
        params: None,
        test: false,
    })
    .await
    .unwrap();
    assert!(wait_for(&tk, "SELECT COUNT(*) FROM p_sealpilot_trial__broken", 1).await);
    let render = |key: &str, ts: i64, lang: &str| AlertRender {
        text: "Alert\nmore".into(),
        lang: lang.into(),
        context: json!({"key": key, "ts": ts, "rule": key.split('|').next().unwrap()}),
    };
    let r = tk.run_waterfall(render(&k1, t0, "en")).await.unwrap();
    assert_eq!(r.text, "Alert (broken rule #1 this period)\nmore");
    let k2 = format!("loss_cap|1|ETH-USDT-SWAP|long|{}", opened + 5);
    let r = tk.run_waterfall(render(&k2, t0 + 10, "zh")).await.unwrap();
    assert_eq!(r.text, "Alert（本期第 2 次违规）\nmore");
    let r = tk
        .run_waterfall(render(&k1, t0 + 60 * M, "en"))
        .await
        .unwrap();
    assert_eq!(
        r.text, "Alert\nmore",
        "a reminder keeps its number to itself"
    );
    let r = tk
        .run_waterfall(render("risk_cap|1|X|long|5|3", t0, "en"))
        .await
        .unwrap();
    assert_eq!(r.text, "Alert\nmore", "not a trial rule");

    // The equity floor: above it, nothing; at or below, rule.broken equity_floor once per reminder interval.
    *okx.0.lock().unwrap() = 400.0;
    tk.emit(LivePass {
        ts: t0 + 2 * M,
        ..Default::default()
    })
    .await
    .unwrap();
    let mut floor = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while floor.is_none() && tokio::time::Instant::now() < deadline {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(100), tap.recv()).await {
            if ev.event == "rule.broken" && ev.payload["rule_id"] == "equity_floor" {
                floor = Some(ev.payload);
            }
        }
    }
    let floor = floor.expect("an equity-floor alert");
    assert_eq!(floor["alert_key"], "equity_floor|1");
    assert_eq!(floor["severity"], "breach");
    assert_eq!(floor["detail"]["type"], "equity_floor");
    assert_eq!(floor["detail"]["floor"], 500.0);
    assert_eq!(floor["detail"]["equity"], 400.0);
    assert_eq!(floor["msg_key"], "equity_floor");
    assert_eq!(floor["params"], json!({"equity": 400.0, "floor": 500.0}));

    // The daily report's line.
    let sections = tk.services_of::<dyn ReportSection>();
    assert_eq!(sections.len(), 1);
    let line = sections[0].1.section(t0, "en").await.unwrap();
    assert!(line.starts_with("Trial: trade 2/50 · "), "{line}");

    // The benchmark: a closed trade is queued; a pass reads candles through egress and stores the result.
    tk.resolver.set("www.okx.com", &["93.184.216.34"]);
    tk.transport.reply(
        "www.okx.com",
        Reply {
            body: json!({"code": "0", "msg": "", "data": [[ (opened).to_string(), "100", "100", "100", "100", "1" ]]}).to_string(),
            ..Default::default()
        },
    );
    tk.emit(TradeClosed {
        account: 1,
        key: "1|BTC-USDT-SWAP|long|9".into(),
        trip: serde_json::from_value(serde_json::to_value(trip("b", t0 - DAY, -2.0)).unwrap())
            .unwrap(),
        history_key: Some("b".into()),
        reported: None,
        seen: None,
        test: false,
    })
    .await
    .unwrap();
    let (st, v) = call(
        &tk,
        "POST",
        "/api/p/sealpilot.bench/rpc/pass",
        Some(json!({})),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["worked"], 1, "only the old trade is ready");
    let got = bench.results(&[(1, "a".into())]).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].note, "too few candles");
    assert!(!tk.transport.sent_to("www.okx.com").is_empty());
    let (_, v) = call(
        &tk,
        "POST",
        "/api/p/sealpilot.bench/rpc/trade",
        Some(json!({"account": 1, "key": "b"})),
    )
    .await;
    assert_eq!(v["state"], "waiting");
    // No OKX market: stored with no control, not pending for ever.
    tk.transport.reply(
        "www.okx.com",
        Reply {
            body: json!({"code": "51001", "msg": "Instrument ID does not exist", "data": []})
                .to_string(),
            ..Default::default()
        },
    );
    app.trips.lock().unwrap().push((1, {
        let mut t = trip("c", start_ms + 2 * DAY, 1.0);
        t.inst = "kPEPE".into();
        t.base = "kPEPE".into();
        t
    }));
    bench.want(&[(1, "c".into())]).await.unwrap();
    call(
        &tk,
        "POST",
        "/api/p/sealpilot.bench/rpc/pass",
        Some(json!({})),
    )
    .await;
    let got = bench.results(&[(1, "c".into())]).await.unwrap();
    assert_eq!(got[0].control, None);
    assert_eq!(got[0].note, "no OKX market KPEPE-USDT-SWAP");

    // Hot toggle: off hides the routes, services and slots; the data stays; on again, it is all back.
    tk.disable(TRIAL).await.unwrap();
    tk.disable(BENCH).await.unwrap();
    assert!(tk.settle().await);
    assert_eq!(
        call(&tk, "GET", "/api/p/sealpilot.trial/trial", None)
            .await
            .0,
        404
    );
    assert_eq!(
        call(
            &tk,
            "POST",
            "/api/p/sealpilot.bench/rpc/trade",
            Some(json!({"account": 1, "key": "a"}))
        )
        .await
        .0,
        404
    );
    assert!(tk.services_of::<dyn ReportSection>().is_empty());
    assert!(tk.service::<dyn TradeBench>().is_none());
    assert!(tk.footprint(TRIAL).is_empty() && tk.footprint(BENCH).is_empty());
    assert_eq!(count(&tk, "SELECT COUNT(*) FROM trial_periods").await, 1);
    assert_eq!(count(&tk, "SELECT COUNT(*) FROM trip_stop_cover").await, 1);
    assert_eq!(count(&tk, "SELECT COUNT(*) FROM trade_benchmarks").await, 2);
    // While off, live passes record nothing.
    tk.emit(LivePass {
        ts: t0,
        closed: vec![closed_live(opened + 7)],
        ..Default::default()
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(count(&tk, "SELECT COUNT(*) FROM trip_stop_cover").await, 1);
    tk.enable(TRIAL).await.unwrap();
    tk.enable(BENCH).await.unwrap();
    tk.settle().await;
    let (st, v) = call(
        &tk,
        "GET",
        &format!("/api/p/sealpilot.trial/trial/{id}"),
        None,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(v["trial"]["status"], "active");
    assert_eq!(
        v["card"]["benchmark"]["no_prices"], 2,
        "the stored results are read again"
    );

    // Ending keeps the final card; an ended period can be removed.
    let (st, v) = call(
        &tk,
        "POST",
        &format!("/api/p/sealpilot.trial/trial/{id}/end"),
        None,
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert!(v["card"]["verdict"].is_object());
    assert!(tk.services_of::<dyn ReportSection>()[0]
        .1
        .section(t0, "en")
        .await
        .is_none());
    assert_eq!(
        call(
            &tk,
            "DELETE",
            &format!("/api/p/sealpilot.trial/trial/{id}"),
            None
        )
        .await
        .0,
        204
    );
    assert_eq!(count(&tk, "SELECT COUNT(*) FROM trial_periods").await, 0);
}
