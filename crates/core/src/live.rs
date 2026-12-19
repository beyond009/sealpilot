//! The live monitor's data plane: positions, stops and orders from a snapshot become tracked trips. Pure: the
//! caller fetches the snapshot, keeps the state between calls and sends the alerts.
//!
//! A live trip is one position from the time it appears until it is gone (same account, instrument and side).
//!
//! The rule checks belong to the `rules.core` plugin (`sealpilot-rules`, re-exported here). The monitor's pass is
//! [`track`], then the rules over the tracked trips, then [`advance`]; [`evaluate`] runs all three, as before.

use crate::{Dir, RuleSettings};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub use sealpilot_rules::live::{check_pass, on_stream, Pass, RuleState, StreamFact};
pub use sealpilot_rules::msg::{render, Alert, Message, PosText, TripText};
pub use sealpilot_rules::{day_start, LiveTrip, DAY, HOUR, MINUTE};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub account: i64,
    pub inst: String,
    pub base: String,
    pub dir: Dir,
    /// Base-asset quantity.
    pub qty: f64,
    pub entry: f64,
    pub mark: f64,
    pub upl: f64,
    pub notional: f64,
    /// When the exchange says the position opened (OKX does, Binance does not).
    pub opened_ms: Option<i64>,
    pub leverage: Option<f64>,
    pub liq_px: Option<f64>,
}

/// A stop order on the losing side of a position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stop {
    pub account: i64,
    pub inst: String,
    pub dir: Dir,
    pub trigger: f64,
    /// Share of the position it closes, 0..1.
    pub frac: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Order {
    pub account: i64,
    pub inst: String,
    /// "buy" or "sell".
    pub side: String,
    pub dir: Option<Dir>,
    pub px: f64,
    pub qty: f64,
    pub kind: String,
    pub reduce_only: bool,
    pub id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub ts: i64,
    pub positions: Vec<Position>,
    pub stops: Vec<Stop>,
    pub orders: Vec<Order>,
    /// Realized result (trades, fees, funding) since the start of the trading day, per account.
    pub day_pnl: BTreeMap<i64, f64>,
    /// Accounts that could not be read this time: their positions are kept as they were.
    pub failed: BTreeSet<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosedTrip {
    pub account: i64,
    pub inst: String,
    pub dir: Dir,
    pub opened_ms: i64,
    pub closed_ms: i64,
    pub max_notional: f64,
    pub pnl: Option<f64>,
    pub liquidated: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LiveState {
    pub trips: BTreeMap<String, LiveTrip>,
    /// Alert key → when it was last sent.
    pub sent: BTreeMap<String, i64>,
    /// Close time and largest size of the last winning trade.
    pub last_win: Option<(i64, f64)>,
    /// Closed in the last eight days.
    pub closed: Vec<ClosedTrip>,
    /// Closed, waiting for the exchange to report the result.
    pub pending: Vec<LiveTrip>,
    /// Start of the current trading day (ms).
    pub day: i64,
    pub day_stop_hit: bool,
}

/// Of the stops on the loss side of the entry, the trigger furthest from it.
pub fn first_loss_stop(dir: Dir, entry: f64, stops: &[&Stop]) -> Option<f64> {
    let loss_side = stops.iter().map(|s| s.trigger).filter(|&x| {
        x > 0.0
            && match dir {
                Dir::Long => x < entry,
                Dir::Short => x > entry,
            }
    });
    match dir {
        Dir::Long => loss_side.reduce(f64::min),
        Dir::Short => loss_side.reduce(f64::max),
    }
}

/// Share of the position covered by stops, and the loss if every stop fills at its trigger.
pub fn stop_view(dir: Dir, entry: f64, qty: f64, stops: &[&Stop]) -> (f64, f64) {
    let mut frac = 0.0;
    let mut loss = 0.0;
    for s in stops {
        let gap = match dir {
            Dir::Long => entry - s.trigger,
            Dir::Short => s.trigger - entry,
        };
        frac += s.frac;
        loss += gap.max(0.0) * s.frac * qty;
    }
    (frac.min(1.0), loss)
}

fn trip_key(account: i64, inst: &str, dir: Dir) -> String {
    format!(
        "{account}|{inst}|{}",
        if dir == Dir::Long { "long" } else { "short" }
    )
}

/// What [`track`] found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tracked {
    /// Keys of trips first seen in this snapshot.
    pub new: Vec<String>,
    /// Trips gone since the last snapshot (their result is not known yet: pass it to `on_close` once the exchange
    /// reports it).
    pub closed: Vec<LiveTrip>,
}

/// The data plane of one pass: updates the tracked trips from the snapshot (new, changed and gone positions,
/// stop cover, the risk at the stops, the first full cover and the first stop). `last_qty` / `last_upl` keep
/// the previous pass's values for the rules; [`advance`] moves them on.
pub fn track(state: &mut LiveState, snap: &Snapshot) -> Tracked {
    let now = snap.ts;
    let mut seen = BTreeSet::new();
    let mut new = Vec::new();
    for p in &snap.positions {
        let k = trip_key(p.account, &p.inst, p.dir);
        seen.insert(k.clone());
        let t = state.trips.entry(k.clone()).or_insert_with(|| {
            new.push(k.clone());
            LiveTrip {
                key: k.clone(),
                account: p.account,
                inst: p.inst.clone(),
                base: p.base.clone(),
                dir: p.dir,
                first_seen: now,
                opened_ms: p.opened_ms.unwrap_or(now),
                entry: p.entry,
                mark: p.mark,
                qty: p.qty,
                upl: p.upl,
                notional: p.notional,
                last_qty: p.qty,
                last_upl: p.upl,
                max_qty: p.qty,
                max_notional: p.notional,
                stop_frac: 0.0,
                stop_loss: 0.0,
                closed_ms: None,
                first_full_ms: None,
                first_stop: None,
            }
        });
        if let Some(o) = p.opened_ms {
            if o > t.opened_ms {
                // The exchange reports a newer open time: one trip closed and another opened between two checks.
                t.opened_ms = o;
                t.first_seen = now;
                t.max_qty = p.qty;
                t.last_qty = p.qty;
                t.max_notional = p.notional;
                t.first_full_ms = None;
                t.first_stop = None;
            }
        }
        t.entry = p.entry;
        t.mark = p.mark;
        t.qty = p.qty;
        t.upl = p.upl;
        t.notional = p.notional;
    }
    let mut closed = Vec::new();
    let gone: Vec<String> = state
        .trips
        .iter()
        .filter(|(k, t)| !seen.contains(*k) && !snap.failed.contains(&t.account))
        .map(|(k, _)| k.clone())
        .collect();
    for k in gone {
        if let Some(mut t) = state.trips.remove(&k) {
            t.closed_ms = Some(now);
            closed.push(t);
        }
    }

    let mut by_trip: BTreeMap<String, Vec<&Stop>> = BTreeMap::new();
    for s in &snap.stops {
        by_trip
            .entry(trip_key(s.account, &s.inst, s.dir))
            .or_default()
            .push(s);
    }
    for (k, t) in state.trips.iter_mut() {
        if snap.failed.contains(&t.account) {
            continue;
        }
        let stops = by_trip.get(k).map(Vec::as_slice).unwrap_or(&[]);
        let (frac, loss) = stop_view(t.dir, t.entry, t.qty, stops);
        t.stop_frac = frac;
        t.stop_loss = loss;
        if frac >= 0.99 && t.first_full_ms.is_none() {
            t.first_full_ms = Some(now);
        }
        if t.first_stop.is_none() {
            t.first_stop = first_loss_stop(t.dir, t.entry, stops);
        }
    }
    Tracked { new, closed }
}

/// After the rules ran: this pass's size and result become the "previous" ones, and the largest size grows.
pub fn advance(state: &mut LiveState, snap: &Snapshot) {
    for t in state.trips.values_mut() {
        if snap.failed.contains(&t.account) {
            continue;
        }
        t.last_qty = t.qty;
        t.last_upl = t.upl;
        t.max_qty = t.max_qty.max(t.qty);
        t.max_notional = t.max_notional.max(t.notional);
    }
}

impl LiveState {
    /// The rules' memory, taken out of the state (put it back with [`put_rules`](Self::put_rules)).
    pub fn take_rules(&mut self) -> RuleState {
        RuleState {
            sent: std::mem::take(&mut self.sent),
            last_win: self.last_win.take(),
            day: self.day,
            day_stop_hit: self.day_stop_hit,
        }
    }

    pub fn put_rules(&mut self, r: RuleState) {
        self.sent = r.sent;
        self.last_win = r.last_win;
        self.day = r.day;
        self.day_stop_hit = r.day_stop_hit;
    }
}

/// Check a snapshot: [`track`], the `rules.core` rules over the trips, [`advance`]. Returns the alerts to send and
/// the trips that closed since the last check (pass them to `on_close` once the exchange reports the result).
pub fn evaluate(
    state: &mut LiveState,
    snap: &Snapshot,
    r: &RuleSettings,
    names: &BTreeMap<i64, String>,
) -> (Vec<Alert>, Vec<LiveTrip>) {
    let day = day_start(snap.ts, r.tz_offset_min);
    let tracked = track(state, snap);
    let mut rs = state.take_rules();
    let alerts = check_pass(
        &mut rs,
        &Pass {
            now: snap.ts,
            day,
            trips: &state.trips,
            new: &tracked.new,
            failed: &snap.failed,
            day_pnl: &snap.day_pnl,
        },
        r,
        names,
    );
    state.put_rules(rs);
    advance(state, snap);
    (alerts, tracked.closed)
}

/// Record a closed trip once its result is known (`pnl` None: the exchange never reported it), and run the
/// `rules.core` rules on it (loss cap, liquidation, the last win).
pub fn on_close(
    state: &mut LiveState,
    t: &LiveTrip,
    pnl: Option<f64>,
    liquidated: bool,
    r: &RuleSettings,
    account_name: &str,
) -> Vec<Alert> {
    let closed_ms = t.closed_ms.unwrap_or(t.opened_ms);
    state.closed.push(ClosedTrip {
        account: t.account,
        inst: t.inst.clone(),
        dir: t.dir,
        opened_ms: t.opened_ms,
        closed_ms,
        max_notional: t.max_notional,
        pnl,
        liquidated,
    });
    state.closed.retain(|c| closed_ms - c.closed_ms < 8 * DAY);
    let mut rs = state.take_rules();
    let out = sealpilot_rules::live::on_close(&mut rs, t, pnl, liquidated, r, account_name);
    state.put_rules(rs);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_700_000_000_000;

    fn names() -> BTreeMap<i64, String> {
        BTreeMap::from([(1, "OKX".to_string()), (2, "Binance".to_string())])
    }

    fn pos(
        account: i64,
        inst: &str,
        dir: Dir,
        qty: f64,
        upl: f64,
        opened: Option<i64>,
    ) -> Position {
        Position {
            account,
            inst: inst.into(),
            base: crate::trips::base_of(inst),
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

    fn snap(ts: i64, positions: Vec<Position>, stops: Vec<Stop>) -> Snapshot {
        Snapshot {
            ts,
            positions,
            stops,
            ..Default::default()
        }
    }

    fn rules(a: &[Alert]) -> Vec<&str> {
        a.iter().map(|x| x.rule.as_str()).collect()
    }

    #[test]
    fn no_stop_after_grace_then_reminds() {
        let r = RuleSettings::default();
        let mut st = LiveState::default();
        let p = vec![pos(1, "BTC-USDT-SWAP", Dir::Long, 1.0, 0.0, Some(T0))];
        let (a, _) = evaluate(&mut st, &snap(T0 + MINUTE, p.clone(), vec![]), &r, &names());
        assert!(a.is_empty(), "inside the grace period");
        let (a, _) = evaluate(
            &mut st,
            &snap(T0 + 6 * MINUTE, p.clone(), vec![]),
            &r,
            &names(),
        );
        assert_eq!(rules(&a), ["no_stop"]);
        let (a, _) = evaluate(
            &mut st,
            &snap(T0 + 30 * MINUTE, p.clone(), vec![]),
            &r,
            &names(),
        );
        assert!(a.is_empty(), "not before the reminder interval");
        let (a, _) = evaluate(&mut st, &snap(T0 + 67 * MINUTE, p, vec![]), &r, &names());
        assert_eq!(rules(&a), ["no_stop"]);
    }

    #[test]
    fn first_loss_side_stop_is_kept_until_close() {
        let r = RuleSettings::default();
        let mut st = LiveState::default();
        let inst = "BTC-USDT-SWAP";
        let p = vec![pos(1, inst, Dir::Long, 1.0, 0.0, Some(T0))];
        evaluate(&mut st, &snap(T0 + MINUTE, p.clone(), vec![]), &r, &names());
        // A stop above the entry (locking profit) is not a planned stop; the furthest loss-side one is.
        let stops = vec![
            stop(1, inst, Dir::Long, 101.0, 0.3),
            stop(1, inst, Dir::Long, 97.0, 0.3),
            stop(1, inst, Dir::Long, 95.0, 0.4),
        ];
        evaluate(
            &mut st,
            &snap(T0 + 2 * MINUTE, p.clone(), stops),
            &r,
            &names(),
        );
        // Moving the stop later does not change it.
        let moved = vec![stop(1, inst, Dir::Long, 99.0, 1.0)];
        evaluate(&mut st, &snap(T0 + 3 * MINUTE, p, moved), &r, &names());
        let (_, closed) = evaluate(
            &mut st,
            &snap(T0 + 4 * MINUTE, vec![], vec![]),
            &r,
            &names(),
        );
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].first_stop, Some(95.0));
    }

    #[test]
    fn short_stop_is_above_the_entry() {
        let a = stop(1, "X", Dir::Short, 103.0, 1.0);
        let b = stop(1, "X", Dir::Short, 98.0, 1.0);
        assert_eq!(first_loss_stop(Dir::Short, 100.0, &[&a, &b]), Some(103.0));
        assert_eq!(first_loss_stop(Dir::Short, 100.0, &[&b]), None);
    }

    #[test]
    fn stop_too_far_is_a_risk_cap_alert() {
        let r = RuleSettings::default(); // 50 per trade
        let mut st = LiveState::default();
        // 1 coin long from 100, stop at 40: loses 60 at the stop.
        let (a, _) = evaluate(
            &mut st,
            &snap(
                T0 + 10 * MINUTE,
                vec![pos(1, "ETH-USDT-SWAP", Dir::Long, 1.0, 0.0, Some(T0))],
                vec![stop(1, "ETH-USDT-SWAP", Dir::Long, 40.0, 1.0)],
            ),
            &r,
            &names(),
        );
        assert_eq!(rules(&a), ["risk_cap"]);
        assert!((st.trips.values().next().unwrap().stop_loss - 60.0).abs() < 1e-9);
    }

    #[test]
    fn partial_stop_still_alerts() {
        let r = RuleSettings::default();
        let mut st = LiveState::default();
        let (a, _) = evaluate(
            &mut st,
            &snap(
                T0 + 10 * MINUTE,
                vec![pos(1, "ETH-USDT-SWAP", Dir::Short, 1.0, 0.0, Some(T0))],
                vec![stop(1, "ETH-USDT-SWAP", Dir::Short, 120.0, 0.5)],
            ),
            &r,
            &names(),
        );
        assert_eq!(rules(&a), ["no_stop"]);
        assert!(render(&a[0].message, "en").contains("50%"));
    }

    #[test]
    fn adding_while_under_water() {
        let r = RuleSettings::default();
        let mut st = LiveState::default();
        let s = vec![stop(2, "SOLUSDT", Dir::Long, 90.0, 1.0)];
        evaluate(
            &mut st,
            &snap(
                T0,
                vec![pos(2, "SOLUSDT", Dir::Long, 1.0, -5.0, None)],
                s.clone(),
            ),
            &r,
            &names(),
        );
        let (a, _) = evaluate(
            &mut st,
            &snap(
                T0 + MINUTE,
                vec![pos(2, "SOLUSDT", Dir::Long, 2.0, -6.0, None)],
                s.clone(),
            ),
            &r,
            &names(),
        );
        assert_eq!(rules(&a), ["add_loser"]);
        // adding while in profit is fine
        let (a, _) = evaluate(
            &mut st,
            &snap(
                T0 + 2 * MINUTE,
                vec![pos(2, "SOLUSDT", Dir::Long, 2.0, 3.0, None)],
                s.clone(),
            ),
            &r,
            &names(),
        );
        assert!(a.is_empty());
        let (a, _) = evaluate(
            &mut st,
            &snap(
                T0 + 3 * MINUTE,
                vec![pos(2, "SOLUSDT", Dir::Long, 3.0, 3.0, None)],
                s,
            ),
            &r,
            &names(),
        );
        assert!(a.is_empty());
    }

    #[test]
    fn crowded_counts_across_accounts() {
        let r = RuleSettings::default(); // at most 3
        let mut st = LiveState::default();
        let mut p = vec![
            pos(1, "BTC-USDT-SWAP", Dir::Long, 0.1, 0.0, Some(T0)),
            pos(1, "ETH-USDT-SWAP", Dir::Long, 0.1, 0.0, Some(T0)),
            pos(2, "SOLUSDT", Dir::Long, 0.1, 0.0, None),
        ];
        let (a, _) = evaluate(&mut st, &snap(T0, p.clone(), vec![]), &r, &names());
        assert!(!rules(&a).contains(&"crowded"));
        p.push(pos(2, "DOGEUSDT", Dir::Long, 0.1, 0.0, None));
        let (a, _) = evaluate(&mut st, &snap(T0 + MINUTE, p, vec![]), &r, &names());
        assert_eq!(rules(&a), ["crowded"]);
    }

    #[test]
    fn closes_and_failed_accounts() {
        let r = RuleSettings::default();
        let mut st = LiveState::default();
        let p = vec![
            pos(1, "BTC-USDT-SWAP", Dir::Long, 0.1, 0.0, Some(T0)),
            pos(2, "SOLUSDT", Dir::Short, 1.0, 0.0, None),
        ];
        evaluate(&mut st, &snap(T0, p, vec![]), &r, &names());
        // account 2 could not be read: its position is not treated as closed
        let mut s = snap(T0 + MINUTE, vec![], vec![]);
        s.failed.insert(2);
        let (_, closed) = evaluate(&mut st, &s, &r, &names());
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].account, 1);
        assert_eq!(st.trips.len(), 1);
    }

    #[test]
    fn win_rush_and_loss_cap() {
        let r = RuleSettings::default();
        let mut st = LiveState::default();
        evaluate(
            &mut st,
            &snap(
                T0,
                vec![pos(1, "BTC-USDT-SWAP", Dir::Long, 1.0, 0.0, Some(T0))],
                vec![],
            ),
            &r,
            &names(),
        );
        let (_, closed) = evaluate(&mut st, &snap(T0 + HOUR, vec![], vec![]), &r, &names());
        assert!(on_close(&mut st, &closed[0], Some(30.0), false, &r, "OKX").is_empty());
        let (a, _) = evaluate(
            &mut st,
            &snap(
                T0 + HOUR + 5 * MINUTE,
                vec![pos(
                    1,
                    "ETH-USDT-SWAP",
                    Dir::Short,
                    2.0,
                    0.0,
                    Some(T0 + HOUR + 4 * MINUTE),
                )],
                vec![],
            ),
            &r,
            &names(),
        );
        assert_eq!(rules(&a), ["win_rush"]);
        assert!(render(&a[0].message, "en").contains("bigger"));
        let (_, closed) = evaluate(&mut st, &snap(T0 + 2 * HOUR, vec![], vec![]), &r, &names());
        let a = on_close(&mut st, &closed[0], Some(-80.0), false, &r, "OKX");
        assert_eq!(rules(&a), ["loss_cap"]);
        let a = on_close(&mut st, &closed[0], Some(-80.0), true, &r, "OKX");
        assert_eq!(rules(&a), ["liquidation"]);
    }

    #[test]
    fn daily_limit_then_new_position() {
        let r = RuleSettings {
            tz_offset_min: 480,
            ..Default::default()
        };
        let mut st = LiveState::default();
        let mut s = snap(T0, vec![], vec![]);
        s.day_pnl.insert(1, -100.0);
        s.day_pnl.insert(2, -60.0);
        let (a, _) = evaluate(&mut st, &s, &r, &names());
        assert_eq!(rules(&a), ["daily_limit"]);
        let mut s = snap(
            T0 + MINUTE,
            vec![pos(
                1,
                "BTC-USDT-SWAP",
                Dir::Long,
                0.1,
                0.0,
                Some(T0 + MINUTE),
            )],
            vec![],
        );
        s.day_pnl.insert(1, -160.0);
        let (a, _) = evaluate(&mut st, &s, &r, &names());
        assert_eq!(rules(&a), ["daily_limit"]);
        assert!(render(&a[0].message, "zh").contains("又开了新仓"));
        // the next trading day starts fresh
        let (_, _) = evaluate(
            &mut st,
            &snap(day_start(T0, 480) + DAY + MINUTE, vec![], vec![]),
            &r,
            &names(),
        );
        assert!(!st.day_stop_hit);
    }

    #[test]
    fn switched_off_rules_stay_quiet() {
        let mut r = RuleSettings::default();
        r.enabled.no_stop = false;
        let mut st = LiveState::default();
        let (a, _) = evaluate(
            &mut st,
            &snap(
                T0 + HOUR,
                vec![pos(1, "BTC-USDT-SWAP", Dir::Long, 0.1, 0.0, Some(T0))],
                vec![],
            ),
            &r,
            &names(),
        );
        assert!(a.is_empty());
    }

    #[test]
    fn day_start_respects_offset() {
        // 2023-11-14 22:13:20 UTC is 2023-11-15 06:13:20 at UTC+8: the day starts 2023-11-14 16:00 UTC.
        assert_eq!(day_start(T0, 480), 1_699_977_600_000);
        assert_eq!(day_start(T0, 0), 1_699_920_000_000);
    }

    #[test]
    fn track_keeps_the_previous_size_for_the_rules() {
        let mut st = LiveState::default();
        let s1 = snap(
            T0,
            vec![pos(2, "SOLUSDT", Dir::Long, 1.0, -5.0, None)],
            vec![],
        );
        let t = track(&mut st, &s1);
        assert_eq!(t.new, vec!["2|SOLUSDT|long".to_string()]);
        advance(&mut st, &s1);
        let s2 = snap(
            T0 + MINUTE,
            vec![pos(2, "SOLUSDT", Dir::Long, 2.0, -6.0, None)],
            vec![],
        );
        let t = track(&mut st, &s2);
        assert!(t.new.is_empty());
        let trip = st.trips.values().next().unwrap();
        assert_eq!((trip.qty, trip.last_qty, trip.last_upl), (2.0, 1.0, -5.0));
        advance(&mut st, &s2);
        let trip = st.trips.values().next().unwrap();
        assert_eq!((trip.last_qty, trip.max_qty), (2.0, 2.0));
    }
}
