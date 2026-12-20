//! One test (at least) per rule, straight on the pure functions.

use crate::live::ALERT_RISK_LEVELS;
use crate::*;
use std::collections::{BTreeMap, BTreeSet};

const T0: i64 = 1_700_000_000_000;

fn trip(account: i64, inst: &str, dir: Dir, qty: f64, opened: i64) -> LiveTrip {
    LiveTrip {
        key: format!(
            "{account}|{inst}|{}",
            if dir == Dir::Long { "long" } else { "short" }
        ),
        account,
        inst: inst.into(),
        base: inst.split('-').next().unwrap_or(inst).into(),
        dir,
        first_seen: opened,
        opened_ms: opened,
        entry: 100.0,
        mark: 100.0,
        qty,
        upl: 0.0,
        notional: qty * 100.0,
        last_qty: qty,
        last_upl: 0.0,
        max_qty: qty,
        max_notional: qty * 100.0,
        stop_frac: 1.0,
        stop_loss: 10.0,
        closed_ms: None,
        first_full_ms: None,
        first_stop: None,
    }
}

fn names() -> BTreeMap<i64, String> {
    BTreeMap::from([(1, "OKX".to_string()), (2, "Binance".to_string())])
}

struct In {
    trips: BTreeMap<String, LiveTrip>,
    new: Vec<String>,
    failed: BTreeSet<i64>,
    day_pnl: BTreeMap<i64, f64>,
}

impl In {
    fn of(ts: Vec<LiveTrip>, new: bool) -> In {
        let trips: BTreeMap<String, LiveTrip> =
            ts.into_iter().map(|t| (t.key.clone(), t)).collect();
        let new = if new {
            trips.keys().cloned().collect()
        } else {
            Vec::new()
        };
        In {
            trips,
            new,
            failed: BTreeSet::new(),
            day_pnl: BTreeMap::new(),
        }
    }

    fn run(&self, st: &mut RuleState, now: i64, r: &RuleSettings) -> Vec<Alert> {
        let p = Pass {
            now,
            day: day_start(now, r.tz_offset_min),
            trips: &self.trips,
            new: &self.new,
            failed: &self.failed,
            day_pnl: &self.day_pnl,
        };
        check_pass(st, &p, r, &names())
    }
}

fn ids(a: &[Alert]) -> Vec<&str> {
    a.iter().map(|x| x.rule.as_str()).collect()
}

#[test]
fn no_stop_waits_for_the_grace_period_then_reminds() {
    let r = RuleSettings::default();
    let mut st = RuleState::default();
    let mut t = trip(1, "BTC-USDT-SWAP", Dir::Long, 1.0, T0);
    t.stop_frac = 0.0;
    t.stop_loss = 0.0;
    let i = In::of(vec![t], false);
    assert!(i.run(&mut st, T0 + MINUTE, &r).is_empty());
    let a = i.run(&mut st, T0 + 6 * MINUTE, &r);
    assert_eq!(ids(&a), ["no_stop"]);
    assert_eq!(a[0].key, format!("no_stop|1|BTC-USDT-SWAP|long|{T0}"));
    assert!(i.run(&mut st, T0 + 30 * MINUTE, &r).is_empty());
    assert_eq!(ids(&i.run(&mut st, T0 + 67 * MINUTE, &r)), ["no_stop"]);
    assert_eq!(
        render(&a[0].message, "en"),
        "⚠️ No stop: OKX BTC-USDT-SWAP long 1 BTC @ 100, unrealized 0.00 (open for 6 min)"
    );
    assert_eq!(
        render(&a[0].message, "zh"),
        "⚠️ 没有止损单：OKX BTC-USDT-SWAP 多 1 BTC @ 100，浮盈 0.00（已开仓 6 分钟）"
    );
}

#[test]
fn no_stop_partial_cover() {
    let r = RuleSettings::default();
    let mut st = RuleState::default();
    let mut t = trip(1, "ETH-USDT-SWAP", Dir::Short, 1.0, T0);
    t.stop_frac = 0.5;
    let a = In::of(vec![t], false).run(&mut st, T0 + 10 * MINUTE, &r);
    assert_eq!(ids(&a), ["no_stop"]);
    assert!(render(&a[0].message, "en").contains("50%"));
}

#[test]
fn risk_cap_above_the_per_trade_limit() {
    let r = RuleSettings::default(); // 50
    let mut st = RuleState::default();
    let mut t = trip(1, "ETH-USDT-SWAP", Dir::Long, 1.0, T0);
    t.stop_loss = 52.0; // within 5 %
    assert!(In::of(vec![t.clone()], false)
        .run(&mut st, T0 + MINUTE, &r)
        .is_empty());
    t.stop_loss = 60.0;
    let a = In::of(vec![t], false).run(&mut st, T0 + 2 * MINUTE, &r);
    assert_eq!(ids(&a), ["risk_cap"]);
    assert!(render(&a[0].message, "en").contains("-60.00"));
}

#[test]
fn open_risk_sums_every_stop() {
    let r = RuleSettings::default(); // cap 150
    let mut st = RuleState::default();
    let ts: Vec<LiveTrip> = ["A", "B", "C", "D"]
        .iter()
        .map(|i| {
            let mut t = trip(1, i, Dir::Long, 1.0, T0);
            t.stop_loss = 45.0;
            t
        })
        .collect();
    let a = In::of(ts, false).run(&mut st, T0 + MINUTE, &r);
    assert_eq!(ids(&a), ["open_risk"]);
    assert!(render(&a[0].message, "zh").contains("180"));
}

#[test]
fn add_loser_compares_with_the_previous_pass() {
    let r = RuleSettings::default();
    let mut st = RuleState::default();
    let mut t = trip(2, "SOLUSDT", Dir::Long, 2.0, T0);
    t.last_qty = 1.0;
    t.last_upl = -5.0;
    let a = In::of(vec![t.clone()], false).run(&mut st, T0 + MINUTE, &r);
    assert_eq!(ids(&a), ["add_loser"]);
    // Adding while in profit is fine.
    t.last_upl = 3.0;
    t.qty = 3.0;
    assert!(In::of(vec![t], false)
        .run(&mut st, T0 + 2 * MINUTE, &r)
        .is_empty());
}

#[test]
fn long_hold_once() {
    let r = RuleSettings::default(); // 48 h
    let mut st = RuleState::default();
    let i = In::of(vec![trip(1, "BTC", Dir::Long, 1.0, T0)], false);
    assert!(i.run(&mut st, T0 + 47 * HOUR, &r).is_empty());
    assert_eq!(ids(&i.run(&mut st, T0 + 48 * HOUR, &r)), ["long_hold"]);
    assert!(i.run(&mut st, T0 + 49 * HOUR, &r).is_empty());
}

#[test]
fn crowded_on_a_new_position_across_accounts() {
    let r = RuleSettings::default(); // at most 3
    let mut st = RuleState::default();
    let mut i = In::of(
        vec![
            trip(1, "BTC", Dir::Long, 0.1, T0),
            trip(1, "ETH", Dir::Long, 0.1, T0),
            trip(2, "SOL", Dir::Long, 0.1, T0),
            trip(2, "DOGE", Dir::Long, 0.1, T0),
        ],
        false,
    );
    i.new = vec!["2|DOGE|long".into()];
    let a = i.run(&mut st, T0, &r);
    assert_eq!(ids(&a), ["crowded"]);
    match &a[0].message {
        Message::Crowded { count, others, .. } => {
            assert_eq!(*count, 4);
            assert_eq!(others.len(), 3);
        }
        m => panic!("{m:?}"),
    }
}

#[test]
fn off_list_only_with_a_list() {
    let mut r = RuleSettings::default();
    r.enabled.off_list = true;
    let mut st = RuleState::default();
    let i = In::of(vec![trip(1, "PEPE-USDT-SWAP", Dir::Long, 1.0, T0)], true);
    assert!(i.run(&mut st, T0, &r).is_empty(), "empty list: no rule");
    r.watchlist = vec!["btc".into()];
    let mut st = RuleState::default();
    assert_eq!(ids(&i.run(&mut st, T0, &r)), ["off_list"]);
    r.watchlist.push("Pepe".into());
    let mut st = RuleState::default();
    assert!(i.run(&mut st, T0, &r).is_empty());
}

#[test]
fn daily_limit_then_a_new_position_then_a_new_day() {
    let r = RuleSettings {
        tz_offset_min: 480,
        ..Default::default()
    };
    let mut st = RuleState::default();
    let mut i = In::of(vec![], false);
    i.day_pnl = BTreeMap::from([(1, -100.0), (2, -60.0)]);
    let a = i.run(&mut st, T0, &r);
    assert_eq!(ids(&a), ["daily_limit"]);
    assert!(st.day_stop_hit);
    // An unreadable account holds the daily stop back.
    let mut st2 = RuleState::default();
    i.failed.insert(2);
    assert!(i.run(&mut st2, T0, &r).is_empty());
    let i = In::of(vec![trip(1, "BTC-USDT-SWAP", Dir::Long, 0.1, T0)], true);
    let a = i.run(&mut st, T0 + MINUTE, &r);
    assert_eq!(ids(&a), ["daily_limit"]);
    assert!(render(&a[0].message, "zh").contains("又开了新仓"));
    let i = In::of(vec![], false);
    i.run(&mut st, day_start(T0, 480) + DAY + MINUTE, &r);
    assert!(!st.day_stop_hit);
}

#[test]
fn win_rush_after_a_winning_close() {
    let r = RuleSettings::default(); // 30 min
    let mut st = RuleState::default();
    let mut won = trip(1, "BTC-USDT-SWAP", Dir::Long, 1.0, T0);
    won.closed_ms = Some(T0 + HOUR);
    assert!(on_close(&mut st, &won, Some(30.0), false, &r, "OKX").is_empty());
    assert_eq!(st.last_win, Some((T0 + HOUR, 100.0)));
    let i = In::of(
        vec![trip(
            1,
            "ETH-USDT-SWAP",
            Dir::Short,
            2.0,
            T0 + HOUR + 4 * MINUTE,
        )],
        true,
    );
    let a = i.run(&mut st, T0 + HOUR + 5 * MINUTE, &r);
    assert_eq!(ids(&a), ["win_rush"]);
    assert!(render(&a[0].message, "en").contains("bigger"));
    let late = In::of(vec![trip(1, "SOL", Dir::Short, 2.0, T0 + 2 * HOUR)], true);
    assert!(late.run(&mut st, T0 + 2 * HOUR, &r).is_empty());
}

#[test]
fn loss_cap_and_liquidation_on_close() {
    let r = RuleSettings::default();
    let mut st = RuleState::default();
    let mut t = trip(1, "BTC-USDT-SWAP", Dir::Long, 1.0, T0);
    t.closed_ms = Some(T0 + 2 * HOUR);
    assert!(on_close(&mut st, &t, Some(-40.0), false, &r, "OKX").is_empty());
    assert!(on_close(&mut st, &t, None, false, &r, "OKX").is_empty());
    let a = on_close(&mut st, &t, Some(-80.0), false, &r, "OKX");
    assert_eq!(ids(&a), ["loss_cap"]);
    assert_eq!(
        render(&a[0].message, "en"),
        "⚠️ Loss of -80.00 is above the per-trade limit of 50.00: OKX BTC-USDT-SWAP long, held 2.0 h"
    );
    let a = on_close(&mut st, &t, Some(-80.0), true, &r, "OKX");
    assert_eq!(ids(&a), ["liquidation"]);
    assert!(
        on_close(&mut st, &t, Some(-80.0), true, &r, "OKX").is_empty(),
        "once"
    );
}

#[test]
fn stream_rules() {
    let r = RuleSettings::default();
    let fill = StreamFact::Fill {
        id: "9",
        inst: "BTC-USDT-SWAP",
        side: "sell",
        status: "filled",
        filled: 1.0,
        avg: 90.0,
        liquidation: true,
    };
    let a = on_stream(1, "OKX", &fill, T0, &r).unwrap();
    assert_eq!(
        (a.rule.as_str(), a.key.as_str()),
        ("liquidation", "liq_fill|1|9")
    );
    assert_eq!(
        render(&a.message, "zh"),
        "💥 强平成交：OKX BTC-USDT-SWAP 卖 1 @ 90"
    );
    let normal = StreamFact::Fill {
        id: "9",
        inst: "BTC-USDT-SWAP",
        side: "sell",
        status: "filled",
        filled: 1.0,
        avg: 90.0,
        liquidation: false,
    };
    assert!(on_stream(1, "OKX", &normal, T0, &r).is_none());
    let near = StreamFact::NearLiquidation {
        inst: "ETH",
        mark: 10.0,
        liq: 9.5,
    };
    let a = on_stream(2, "B", &near, T0, &r).unwrap();
    assert_eq!(a.key, format!("near_liq|2|ETH|{}", day_start(T0, 0)));
    for l in ALERT_RISK_LEVELS {
        assert!(on_stream(2, "B", &StreamFact::RiskLevel { level: l }, T0, &r).is_some());
    }
    assert!(on_stream(2, "B", &StreamFact::RiskLevel { level: "NORMAL" }, T0, &r).is_none());
    let mut off = r.clone();
    off.enabled.liquidation = false;
    assert!(on_stream(1, "OKX", &fill, T0, &off).is_none());
}

#[test]
fn every_switch_silences_its_rule() {
    // A pass that breaks every pass rule at once.
    let mut r = RuleSettings::default();
    r.enabled.off_list = true;
    r.watchlist = vec!["XRP".into()];
    let mk = || {
        let mut ts: Vec<LiveTrip> = ["BTC", "ETH", "SOL", "DOGE"]
            .iter()
            .map(|i| {
                let mut t = trip(1, i, Dir::Long, 2.0, T0);
                t.stop_frac = 0.0;
                t.stop_loss = 70.0;
                t.last_qty = 1.0;
                t.last_upl = -1.0;
                t
            })
            .collect();
        ts[0].stop_frac = 1.0;
        let mut i = In::of(ts, true);
        i.day_pnl.insert(1, -500.0);
        i
    };
    let run = |r: &RuleSettings| {
        let mut st = RuleState {
            last_win: Some((T0 + 49 * HOUR, 1.0)),
            ..Default::default()
        };
        let mut won = trip(1, "X", Dir::Long, 1.0, T0);
        won.closed_ms = Some(T0 + 49 * HOUR);
        on_close(&mut st, &won, Some(1.0), false, r, "OKX");
        let mut i = mk();
        for t in i.trips.values_mut() {
            t.opened_ms = T0;
        }
        let mut a = i.run(&mut st, T0 + 49 * HOUR, r);
        // after the daily stop, a new position
        let mut j = In::of(vec![trip(2, "NEW", Dir::Short, 1.0, T0 + 49 * HOUR)], true);
        j.trips.values_mut().for_each(|t| t.stop_frac = 1.0);
        a.extend(j.run(&mut st, T0 + 49 * HOUR + 1, r));
        let mut lost = trip(1, "L", Dir::Long, 1.0, T0);
        lost.closed_ms = Some(T0 + HOUR);
        a.extend(on_close(&mut st, &lost, Some(-100.0), false, r, "OKX"));
        a.extend(on_close(&mut st, &lost, Some(-100.0), true, r, "OKX"));
        a.into_iter().map(|a| a.rule).collect::<BTreeSet<_>>()
    };
    let all = run(&r);
    for id in RULE_IDS {
        assert!(
            all.contains(*id),
            "{id} fires in the full scenario: {all:?}"
        );
        let mut off = r.clone();
        off.enabled.set(id, false);
        assert!(!run(&off).contains(*id), "{id} is silent when off");
    }
}

#[test]
fn failed_accounts_are_not_judged() {
    let r = RuleSettings::default();
    let mut st = RuleState::default();
    let mut t = trip(2, "SOL", Dir::Long, 1.0, T0);
    t.stop_frac = 0.0;
    let mut i = In::of(vec![t], false);
    i.failed.insert(2);
    assert!(i.run(&mut st, T0 + HOUR, &r).is_empty());
}

#[test]
fn old_alert_keys_are_forgotten_after_three_days() {
    let r = RuleSettings::default();
    let mut st = RuleState::default();
    st.sent.insert("x".into(), T0);
    In::of(vec![], false).run(&mut st, T0 + 3 * DAY + 1, &r);
    assert!(st.sent.is_empty());
}

#[test]
fn message_key_and_params_round_trip() {
    let m = Message::RiskCap {
        pos: PosText {
            account: "[account]".into(),
            inst: "BTC".into(),
            base: "BTC".into(),
            dir: Dir::Short,
            qty: 1.0,
            entry: 2.0,
            upl: -3.0,
        },
        loss: 60.0,
        limit: 50.0,
    };
    assert_eq!(m.key(), "risk_cap");
    let p = m.params();
    assert!(p.get("type").is_none());
    assert_eq!(p["limit"], 50.0);
    let mut back = Message::from_parts(&m.key(), &p).unwrap();
    assert_eq!(back, m);
    back.set_account("Main");
    assert_eq!(back.account(), Some("Main"));
    assert!(Message::from_parts("nope", &p).is_none());
}

#[test]
fn severities_match_the_monitor() {
    assert_eq!(severity("liquidation"), "breach");
    assert_eq!(severity("risk_cap"), "breach");
    assert_eq!(severity("daily_limit"), "warn");
    assert_eq!(severity("no_stop"), "warn");
}

#[test]
fn money_text() {
    assert_eq!(msg::usd(-1234.5), "-1,234");
    assert_eq!(msg::usd(12.345), "+12.35");
    assert_eq!(msg::usd(0.0), "0.00");
}

#[test]
fn day_start_respects_offset() {
    assert_eq!(day_start(T0, 480), 1_699_977_600_000);
    assert_eq!(day_start(T0, 0), 1_699_920_000_000);
}

/// A stock account (tastytrade): shares as the size, no funding, no liquidation price, a market that is shut at
/// night and over the weekend. The rules are the same; liquidation and near-liquidation never fire because nothing
/// reports them.
#[test]
fn stock_positions_follow_the_same_rules() {
    // A trader in UTC+8 (the daily limit's day is theirs, not New York's).
    let r = RuleSettings {
        tz_offset_min: 480,
        ..Default::default()
    };
    let names = BTreeMap::from([(3, "tastytrade".to_string())]);
    // Friday 2026-12-18 14:31 UTC = 09:31 in New York (the open), 22:31 in UTC+8.
    let open = 1_797_604_260_000;
    let mut t = trip(3, "AAPL", Dir::Long, 100.0, open);
    t.base = "AAPL".into();
    t.entry = 288.7;
    t.mark = 288.7;
    t.notional = 28_870.0;
    t.stop_frac = 0.0;
    t.stop_loss = 0.0;
    let pass = |st: &mut RuleState, ts: Vec<LiveTrip>, now: i64, day_pnl: BTreeMap<i64, f64>| {
        let trips: BTreeMap<String, LiveTrip> =
            ts.into_iter().map(|t| (t.key.clone(), t)).collect();
        let p = Pass {
            now,
            day: day_start(now, r.tz_offset_min),
            trips: &trips,
            new: &[],
            failed: &BTreeSet::new(),
            day_pnl: &day_pnl,
        };
        check_pass(st, &p, &r, &names)
    };
    let mut st = RuleState::default();
    // No stop after the grace period; the alert counts shares.
    let a = pass(&mut st, vec![t.clone()], open + 6 * MINUTE, BTreeMap::new());
    assert_eq!(ids(&a), ["no_stop"]);
    assert_eq!(
        render(&a[0].message, "en"),
        "⚠️ No stop: tastytrade AAPL long 100 AAPL @ 288.7, unrealized 0.00 (open for 6 min)"
    );
    // A stop 0.60 below the entry on 100 shares risks 60 (limit 50).
    t.stop_frac = 1.0;
    t.stop_loss = 60.0;
    let a = pass(&mut st, vec![t.clone()], open + 7 * MINUTE, BTreeMap::new());
    assert_eq!(ids(&a), ["risk_cap"]);
    // Buying 50 more shares while 100 are losing.
    let mut added = t.clone();
    added.stop_loss = 40.0;
    added.last_qty = 100.0;
    added.last_upl = -30.0;
    added.qty = 150.0;
    let a = pass(&mut st, vec![added], open + 8 * MINUTE, BTreeMap::new());
    assert_eq!(ids(&a), ["add_loser"]);
    // Held over the weekend: the hold counts calendar hours, nights and the weekend included (48 h by
    // default: Sunday 14:31 UTC, while the market is shut).
    t.stop_loss = 40.0;
    let mut st = RuleState::default();
    assert!(pass(&mut st, vec![t.clone()], open + 47 * HOUR, BTreeMap::new()).is_empty());
    assert_eq!(
        ids(&pass(
            &mut st,
            vec![t.clone()],
            open + 48 * HOUR,
            BTreeMap::new()
        )),
        ["long_hold"]
    );
    // The daily limit uses the trader's day: a loss realized at 15:59 New York time on Friday (04:59 Saturday in
    // UTC+8) belongs to Saturday, not to the Friday the session started on.
    let close = open + 6 * HOUR + 28 * MINUTE;
    assert_eq!(day_start(close, 480), day_start(open, 480) + DAY);
    let mut st = RuleState::default();
    let a = pass(&mut st, vec![], close, BTreeMap::from([(3, -160.0)]));
    assert_eq!(ids(&a), ["daily_limit"]);
    // The per-trade loss cap on close; a stock close is never a liquidation.
    t.closed_ms = Some(close);
    let a = on_close(&mut st, &t, Some(-75.0), false, &r, "tastytrade");
    assert_eq!(ids(&a), ["loss_cap"]);
    assert!(render(&a[0].message, "en").contains("tastytrade AAPL long, held 6.5 h"));
}
