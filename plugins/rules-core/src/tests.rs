use super::*;
use sealpilot_core::live::{
    advance, evaluate, on_close as core_on_close, track, LiveState, Position, Snapshot, Stop,
};
use sealpilot_core::Dir;
use sealpilot_kernel::events::Trip;
use sealpilot_kernel::exchange::{CloseResult, OrderUpdate};
use sealpilot_kernel::journal::{AlertQuery, AlertRecord, JournalStore, LiveView, StopRecord};
use sealpilot_kernel::testing::{manifest_toml, test_kernel, FnPlugin, TestKernel};
use std::sync::Mutex as StdMutex;
use std::time::Duration;

sealpilot_kernel::assert_manifest!("plugin.toml");

const T0: i64 = 1_700_000_000_000;
const MIN: i64 = 60_000;

// ---- parity: the plugin's path (live.pass) gives the monitor's alerts ---------------------------------------

fn pos(account: i64, inst: &str, dir: Dir, qty: f64, upl: f64, opened: Option<i64>) -> Position {
    Position {
        account,
        inst: inst.into(),
        base: inst.split(['-', 'U']).next().unwrap_or(inst).into(),
        dir,
        qty,
        entry: 100.0,
        mark: 100.0,
        upl,
        notional: qty * 100.0,
        opened_ms: opened,
        leverage: None,
        liq_px: None,
    }
}

fn stop(account: i64, inst: &str, dir: Dir, trigger: f64, frac: f64) -> Stop {
    Stop {
        account,
        inst: inst.into(),
        dir,
        trigger,
        frac,
    }
}

/// A day of snapshots that breaks every live rule at least once.
fn script() -> Vec<Snapshot> {
    let mut out = Vec::new();
    let btc = "BTC-USDT-SWAP";
    let mut s = Snapshot {
        ts: T0,
        positions: vec![pos(1, btc, Dir::Long, 1.0, -5.0, Some(T0))],
        ..Default::default()
    };
    out.push(s.clone());
    s.ts = T0 + 10 * MIN;
    s.positions = vec![
        pos(1, btc, Dir::Long, 2.0, -6.0, Some(T0)),
        pos(1, "ETH-USDT-SWAP", Dir::Long, 1.0, 0.0, Some(T0 + 9 * MIN)),
        pos(2, "SOLUSDT", Dir::Long, 1.0, 0.0, None),
        pos(2, "DOGEUSDT", Dir::Long, 1.0, 0.0, None),
    ];
    s.stops = vec![
        stop(1, btc, Dir::Long, 40.0, 1.0),
        stop(1, "ETH-USDT-SWAP", Dir::Long, 30.0, 1.0),
        stop(2, "SOLUSDT", Dir::Long, 20.0, 0.5),
    ];
    out.push(s.clone());
    s.ts = T0 + 80 * MIN;
    out.push(s.clone());
    s.ts = T0 + 49 * 60 * MIN;
    s.day_pnl.insert(1, -400.0);
    out.push(s.clone());
    s.ts += MIN;
    s.positions
        .push(pos(1, "PEPE-USDT-SWAP", Dir::Short, 1.0, 0.0, Some(s.ts)));
    out.push(s.clone());
    s.ts += MIN;
    s.positions.retain(|p| p.inst != btc);
    out.push(s);
    out
}

fn rules_for_parity() -> RuleSettings {
    let mut r = RuleSettings::default();
    r.enabled.off_list = true;
    r.watchlist = vec!["BTC".into(), "ETH".into()];
    r
}

fn live_pass_of(ls: &LiveState, snap: &Snapshot, new: &[String], day: i64) -> LivePass {
    LivePass {
        ts: snap.ts,
        day,
        day_pnl: snap.day_pnl.clone(),
        failed: snap.failed.iter().copied().collect(),
        trips: ls
            .trips
            .iter()
            .map(|(k, t)| {
                (
                    k.clone(),
                    serde_json::from_value(serde_json::to_value(t).unwrap()).unwrap(),
                )
            })
            .collect(),
        opened: new.to_vec(),
        ..Default::default()
    }
}

#[test]
fn live_pass_path_matches_the_monitor() {
    let r = rules_for_parity();
    let names: BTreeMap<i64, String> = [(1, MASK.to_string()), (2, MASK.to_string())].into();
    let mut monitor = LiveState::default();
    let mut tracked = LiveState::default();
    let mut st = RuleState::default();
    let mut all = BTreeSet::new();
    for snap in script() {
        let (want, closed_a) = evaluate(&mut monitor, &snap, &r, &names);
        // The plugin's way: the monitor tracks, emits live.pass between track and advance, rules.core checks.
        let t = track(&mut tracked, &snap);
        let pass = live_pass_of(&tracked, &snap, &t.new, day_start(snap.ts, r.tz_offset_min));
        let input = pass_input(&pass, &r).unwrap();
        let got = check_pass(&mut st, &input.pass(), &r, &masked_names(&input));
        advance(&mut tracked, &snap);
        assert_eq!(got, want, "at {}", snap.ts);
        assert_eq!(t.closed, closed_a);
        // Closes: the monitor's on_close and the plugin's trade.closed path agree.
        for c in closed_a {
            let want = core_on_close(&mut monitor, &c, Some(-80.0), false, &r, MASK);
            let ev = TradeClosed {
                account: c.account,
                key: format!("{}|{}", c.key, c.opened_ms),
                trip: Trip {
                    key: format!("{}|{}", c.key, c.opened_ms),
                    inst: c.inst.clone(),
                    base: c.base.clone(),
                    dir: serde_json::from_value(serde_json::to_value(c.dir).unwrap()).unwrap(),
                    opened_ms: c.opened_ms,
                    closed_ms: c.closed_ms.unwrap(),
                    entry_px: c.entry,
                    exit_px: c.mark,
                    max_qty: c.max_qty,
                    notional: c.max_notional,
                    gross: -80.0,
                    fee: 0.0,
                    funding: 0.0,
                    net: -80.0,
                    liquidated: false,
                    carried: false,
                    leverage: None,
                },
                history_key: None,
                reported: Some(CloseResult {
                    pnl: -80.0,
                    liquidated: false,
                }),
                seen: None,
                test: false,
            };
            let (t, pnl, liq) = closed_trip(&ev);
            let got = on_close(&mut st, &t, pnl, liq, &r, MASK);
            assert_eq!(got, want);
            all.extend(got.into_iter().map(|a| a.rule));
        }
        all.extend(want.into_iter().map(|a| a.rule));
    }
    for id in [
        "no_stop",
        "risk_cap",
        "open_risk",
        "add_loser",
        "long_hold",
        "crowded",
        "off_list",
        "daily_limit",
        "loss_cap",
    ] {
        assert!(all.contains(id), "{id} not covered: {all:?}");
    }
}

#[test]
fn broken_events_carry_key_params_and_trip() {
    let r = RuleSettings::default();
    let mut st = RuleState::default();
    let ev = StreamEvent::RiskLevel {
        level: "MARGIN_CALL".into(),
    };
    let a = on_stream(3, MASK, &stream_fact(&ev).unwrap(), T0, &r).unwrap();
    let b = broken(&a, 3);
    assert_eq!(b.msg_key.as_deref(), Some("risk_level"));
    assert_eq!(b.params.as_ref().unwrap()["level"], "MARGIN_CALL");
    assert_eq!(b.severity, Severity::Breach);
    assert!(b.key.is_none());
    // A position alert names its trip.
    let mut snap_state = LiveState::default();
    let snap = Snapshot {
        ts: T0 + 10 * MIN,
        positions: vec![pos(1, "BTC-USDT-SWAP", Dir::Long, 1.0, 0.0, Some(T0))],
        ..Default::default()
    };
    let t = track(&mut snap_state, &snap);
    let pass = live_pass_of(&snap_state, &snap, &t.new, day_start(snap.ts, 0));
    let input = pass_input(&pass, &r).unwrap();
    let a = check_pass(&mut st, &input.pass(), &r, &masked_names(&input));
    let b = broken(&a[0], account_in_key(&a[0]));
    assert_eq!(b.account, 1);
    assert_eq!(
        b.key.as_deref(),
        Some(&*format!("1|BTC-USDT-SWAP|long|{T0}"))
    );
    assert!(b.message.contains("[account]"));
    let m = sealpilot_rules::Message::from_parts(
        b.msg_key.as_deref().unwrap(),
        b.params.as_ref().unwrap(),
    )
    .unwrap();
    assert_eq!(render(&m, "zh"), render(&a[0].message, "zh"));
}

// ---- in a kernel: emits, hot toggle, a replacement engine ------------------------------------------------

#[derive(Default)]
struct Journal {
    rules: StdMutex<Value>,
}

#[async_trait]
impl JournalStore for Journal {
    async fn stops(&self) -> Result<Vec<StopRecord>> {
        Ok(Vec::new())
    }
    async fn rules(&self) -> Result<Value> {
        Ok(self.rules.lock().unwrap().clone())
    }
    async fn set_rules(&self, rules: Value) -> Result<Value> {
        *self.rules.lock().unwrap() = rules.clone();
        Ok(rules)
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

fn no_stop_pass(ts: i64) -> LivePass {
    let mut ls = LiveState::default();
    let snap = Snapshot {
        ts,
        positions: vec![pos(1, "BTC-USDT-SWAP", Dir::Long, 1.0, 0.0, Some(T0))],
        ..Default::default()
    };
    let t = track(&mut ls, &snap);
    live_pass_of(&ls, &snap, &t.new, day_start(ts, 0))
}

/// A replacement engine: says "stub" on every pass.
fn stub() -> Box<dyn Plugin> {
    struct Stub;
    #[async_trait]
    impl RuleEngine for Stub {
        fn rules(&self) -> Vec<RuleInfo> {
            vec![RuleInfo {
                id: "stub".into(),
                name: "Stub".into(),
                name_zh: None,
            }]
        }
        async fn check(&self, _: &RuleSet, p: &LivePass) -> Result<Vec<RuleBroken>> {
            Ok(vec![RuleBroken {
                account: 0,
                key: None,
                rule_id: "stub".into(),
                severity: Severity::Info,
                message: "stub".into(),
                alert_key: Some(format!("stub|{}", p.ts)),
                ts: Some(p.ts),
                detail: None,
                msg_key: None,
                params: None,
                test: false,
            }])
        }
    }
    FnPlugin::new(
        &manifest_toml(
            "rules.stub",
            "[permissions]\nread = [\"trades\"]\n[events]\nlisten = [\"live.pass@1\"]\nemit = [\"rule.broken@1\"]\n[provides]\nservices = [\"rules:stub\"]",
        ),
        |ctx, _| {
            Box::pin(async move {
                let s: Arc<dyn RuleEngine> = Arc::new(Stub);
                ctx.provide::<dyn RuleEngine>("stub", s.clone())?;
                ctx.on::<LivePass>(move |ctx, p| {
                    let s = s.clone();
                    Box::pin(async move {
                        for ev in s.check(&RuleSet::default(), &p).await.unwrap_or_default() {
                            let _ = ctx.emit(ev).await;
                        }
                    })
                })
            })
        },
    )
}

async fn kernel(journal: Arc<Journal>) -> TestKernel {
    test_kernel()
        .plugin(plugin())
        .plugin(stub())
        .journal(journal)
        .start()
        .await
        .unwrap()
}

/// Emits a pass and returns the rule ids of the `rule.broken` events that follow.
async fn pass_and_collect(tk: &TestKernel, p: LivePass) -> Vec<String> {
    let mut rx = tk.subscribe();
    tk.parallel(p).await.unwrap();
    let mut out = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
    while let Ok(Ok(e)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if e.event == "rule.broken" {
            out.push(e.payload["rule_id"].as_str().unwrap_or("").to_string());
        }
    }
    out
}

#[tokio::test]
async fn emits_rule_broken_and_toggles_without_restart() {
    let j = Arc::new(Journal::default());
    *j.rules.lock().unwrap() = serde_json::to_value(RuleSettings::default()).unwrap();
    let tk = kernel(j.clone()).await;
    tk.enable(ID).await.unwrap();
    assert_eq!(
        sealpilot_kernel::rules::active_engines(&tk),
        vec![ID.to_string()]
    );
    assert_eq!(
        pass_and_collect(&tk, no_stop_pass(T0 + 10 * MIN)).await,
        ["no_stop"]
    );
    // Not again before the reminder: the state is remembered.
    assert!(pass_and_collect(&tk, no_stop_pass(T0 + 20 * MIN))
        .await
        .is_empty());
    // Switching the rule off in the settings takes effect on the next pass.
    let mut r = RuleSettings::default();
    r.enabled.no_stop = false;
    *j.rules.lock().unwrap() = serde_json::to_value(&r).unwrap();
    assert!(pass_and_collect(&tk, no_stop_pass(T0 + 200 * MIN))
        .await
        .is_empty());
    r.enabled.no_stop = true;
    *j.rules.lock().unwrap() = serde_json::to_value(&r).unwrap();
    assert_eq!(
        pass_and_collect(&tk, no_stop_pass(T0 + 201 * MIN)).await,
        ["no_stop"]
    );
    // Turning the plugin off stops it at once; on again, it goes on from its stored state.
    tk.disable(ID).await.unwrap();
    assert!(sealpilot_kernel::rules::active_engines(&tk).is_empty());
    assert!(pass_and_collect(&tk, no_stop_pass(T0 + 400 * MIN))
        .await
        .is_empty());
    assert_eq!(tk.live_effects(ID), 0);
    tk.enable(ID).await.unwrap();
    assert_eq!(
        pass_and_collect(&tk, no_stop_pass(T0 + 400 * MIN)).await,
        ["no_stop"]
    );
    assert!(
        pass_and_collect(&tk, no_stop_pass(T0 + 401 * MIN))
            .await
            .is_empty(),
        "remembered across restarts"
    );
}

#[tokio::test]
async fn another_engine_can_replace_it() {
    let j = Arc::new(Journal::default());
    let tk = kernel(j).await;
    tk.enable(ID).await.unwrap();
    tk.disable(ID).await.unwrap();
    tk.enable("rules.stub").await.unwrap();
    assert_eq!(
        sealpilot_kernel::rules::active_engines(&tk),
        vec!["rules.stub".to_string()]
    );
    assert_eq!(
        pass_and_collect(&tk, no_stop_pass(T0 + 10 * MIN)).await,
        ["stub"]
    );
    let engines = tk.services_of::<dyn RuleEngine>();
    assert_eq!(engines.len(), 1);
    assert_eq!(engines[0].1.rules()[0].id, "stub");
    // Back to the default engine.
    tk.disable("rules.stub").await.unwrap();
    tk.enable(ID).await.unwrap();
    assert_eq!(
        pass_and_collect(&tk, no_stop_pass(T0 + 10 * MIN)).await,
        ["no_stop"]
    );
    let engines = tk.services_of::<dyn RuleEngine>();
    assert_eq!(engines[0].1.rules().len(), RULE_IDS.len());
}

#[tokio::test]
async fn closes_and_streams_through_the_kernel() {
    let j = Arc::new(Journal::default());
    let tk = kernel(j).await;
    tk.enable(ID).await.unwrap();
    let mut rx = tk.subscribe();
    tk.parallel(AccountEvent {
        account: 2,
        ts: T0,
        event: StreamEvent::Order(OrderUpdate {
            ts: T0,
            inst: "BTCUSDT".into(),
            side: "sell".into(),
            status: "filled".into(),
            kind: "market".into(),
            px: 0.0,
            qty: 1.0,
            filled: 1.0,
            avg: 90.0,
            reduce_only: true,
            pnl: -100.0,
            liquidation: true,
            id: "7".into(),
        }),
    })
    .await
    .unwrap();
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
    while let Ok(Ok(e)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if e.event == "rule.broken" {
            seen.push(e.payload);
        }
    }
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0]["alert_key"], "liq_fill|2|7");
    assert_eq!(seen[0]["msg_key"], "liquidation_fill");
    assert_eq!(seen[0]["account"], 2);
}

#[tokio::test]
async fn settings_rpc_validates() {
    let j = Arc::new(Journal::default());
    let tk = kernel(j.clone()).await;
    tk.enable(ID).await.unwrap();
    let call = |m: &str, body: Value| {
        let req = axum::http::Request::post(format!("/api/p/{ID}/rpc/{m}"))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let router = tk.router();
        async move {
            use tower::ServiceExt;
            let res = router.oneshot(req).await.unwrap();
            let status = res.status();
            let b = http_body_util::BodyExt::collect(res.into_body())
                .await
                .unwrap()
                .to_bytes();
            (
                status,
                serde_json::from_slice::<Value>(&b).unwrap_or(Value::Null),
            )
        }
    };
    let mut bad = serde_json::to_value(RuleSettings::default()).unwrap();
    bad["max_loss_usd"] = json!(0);
    let (st, v) = call("save_settings", bad).await;
    assert_eq!(st, 400, "{v}");
    assert!(v["error"].as_str().unwrap().contains("max_loss_usd"));
    let mut good = serde_json::to_value(RuleSettings::default()).unwrap();
    good["max_loss_usd"] = json!(75);
    let (st, _) = call("save_settings", good).await;
    assert_eq!(st, 200);
    assert_eq!(j.rules.lock().unwrap()["max_loss_usd"], 75);
    let (_, v) = call("engines", Value::Null).await;
    assert_eq!(v["active"][0]["name"], "core");
    assert_eq!(v["rules"].as_array().unwrap().len(), RULE_IDS.len());
}

fn closed_event(pnl: f64, test: bool) -> TradeClosed {
    let key = format!("0|TEST-USDT-SWAP|long|{}", T0);
    TradeClosed {
        account: 0,
        key: key.clone(),
        trip: Trip {
            key,
            inst: "TEST-USDT-SWAP".into(),
            base: "TEST".into(),
            dir: sealpilot_kernel::events::Dir::Long,
            opened_ms: T0,
            closed_ms: T0 + 30 * MIN,
            entry_px: 100.0,
            exit_px: 90.0,
            max_qty: 10.0,
            notional: 1000.0,
            gross: pnl,
            fee: 0.0,
            funding: 0.0,
            net: pnl,
            liquidated: false,
            carried: false,
            leverage: None,
        },
        history_key: None,
        reported: Some(CloseResult {
            pnl,
            liquidated: false,
        }),
        seen: None,
        test,
    }
}

async fn closed_and_collect(tk: &TestKernel, ev: TradeClosed) -> Vec<Value> {
    let mut rx = tk.subscribe();
    tk.parallel(ev).await.unwrap();
    let mut out = Vec::new();
    while let Ok(e) = rx.try_recv() {
        if e.event == "rule.broken" {
            assert!(e.test, "answers to a test are marked test");
            out.push(e.payload);
        }
    }
    out
}

/// A self-test trade is judged on a copy of the rules' memory: the same loss twice gives the alert twice, a win
/// leaves no "last win" behind, nothing is saved, and every answer is marked `test`. With the close rules off,
/// the engine still answers (`self_test`).
#[tokio::test]
async fn a_test_trade_is_judged_but_never_remembered() {
    let j = Arc::new(Journal::default());
    *j.rules.lock().unwrap() = serde_json::to_value(RuleSettings::default()).unwrap();
    let tk = kernel(j.clone()).await;
    tk.enable(ID).await.unwrap();
    tk.settle().await;
    let saved = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT value FROM kernel_kv WHERE plugin = 'rules.core' AND key = 'state'",
        )
        .fetch_optional(tk.pool())
        .await
        .unwrap()
    };
    // A real close first, so the rules have a memory on disk (its sent key would hide a repeat).
    tk.parallel(closed_event(-1000.0, false)).await.unwrap();
    let before = saved().await;
    assert!(
        before.as_deref().is_some_and(|s| s.contains("loss_cap|")),
        "{before:?}"
    );
    for _ in 0..2 {
        let got = closed_and_collect(&tk, closed_event(-1000.0, true)).await;
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0]["rule_id"], "loss_cap");
        assert_eq!(got[0]["test"], true);
    }
    let got = closed_and_collect(&tk, closed_event(500.0, true)).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["rule_id"], "self_test");
    assert_eq!(saved().await, before, "the rules' memory is not saved");
    // The close rules off: still an answer.
    let mut r = RuleSettings::default();
    r.enabled.loss_cap = false;
    r.enabled.liquidation = false;
    *j.rules.lock().unwrap() = serde_json::to_value(r).unwrap();
    let got = closed_and_collect(&tk, closed_event(-1000.0, true)).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["rule_id"], "self_test");
}
