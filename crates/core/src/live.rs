//! Live rule checks on a snapshot of open positions, stops and orders. Pure: the caller fetches the snapshot,
//! keeps the state between calls and sends the alerts.
//!
//! A live trip is one position from the time it appears until it is gone (same account, instrument and side).

use crate::{Dir, RuleSettings};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MINUTE: i64 = 60_000;
pub const HOUR: i64 = 3_600_000;
pub const DAY: i64 = 86_400_000;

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
pub struct LiveTrip {
    pub key: String,
    pub account: i64,
    pub inst: String,
    pub base: String,
    pub dir: Dir,
    pub first_seen: i64,
    pub opened_ms: i64,
    pub entry: f64,
    pub mark: f64,
    pub qty: f64,
    pub upl: f64,
    pub notional: f64,
    pub last_qty: f64,
    pub last_upl: f64,
    pub max_qty: f64,
    pub max_notional: f64,
    /// Share of the position covered by stops and the loss if they all fill, from the last check.
    pub stop_frac: f64,
    pub stop_loss: f64,
    pub closed_ms: Option<i64>,
    /// When stops first covered the whole position (None: not yet). Kept for the trial scorecard.
    #[serde(default)]
    pub first_full_ms: Option<i64>,
    /// The first stop price seen on the loss side of the entry (the furthest, if several): the
    /// trade's planned stop unless the user writes another in its notes.
    #[serde(default)]
    pub first_stop: Option<f64>,
}

impl LiveTrip {
    fn id(&self) -> String {
        format!("{}|{}", self.key, self.opened_ms)
    }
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

/// What an alert says; turned into text by `render`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    NoStop {
        pos: PosText,
        covered: f64,
        age_ms: i64,
    },
    RiskCap {
        pos: PosText,
        loss: f64,
        limit: f64,
    },
    AddLoser {
        pos: PosText,
        from: f64,
        to: f64,
        upl_before: f64,
    },
    LongHold {
        pos: PosText,
        age_ms: i64,
        limit_h: f64,
    },
    Crowded {
        pos: PosText,
        count: usize,
        limit: u32,
        others: Vec<String>,
    },
    OffList {
        pos: PosText,
    },
    AfterDailyLimit {
        pos: PosText,
    },
    WinRush {
        pos: PosText,
        after_ms: i64,
        size: f64,
        win_size: f64,
    },
    OpenRisk {
        total: f64,
        cap: f64,
        mult: f64,
    },
    DailyLimit {
        day_pnl: f64,
        limit: f64,
    },
    LossCap {
        trip: TripText,
        pnl: f64,
        limit: f64,
    },
    Liquidated {
        trip: TripText,
        pnl: Option<f64>,
    },
    /// From the streams: a liquidation fill, an account risk level, a price near liquidation.
    LiquidationFill {
        account: String,
        inst: String,
        side: String,
        qty: f64,
        px: f64,
    },
    RiskLevel {
        account: String,
        level: String,
    },
    NearLiquidation {
        account: String,
        inst: String,
        mark: f64,
        liq: f64,
    },
    /// Account equity at or below the floor set for the trial period.
    EquityFloor {
        account: String,
        equity: f64,
        floor: f64,
    },
    /// From a rule the user wrote (see docs/custom-rules.md).
    Custom {
        rule: String,
        text: String,
    },
    OrderUpdate {
        account: String,
        inst: String,
        side: String,
        status: String,
        qty: f64,
        px: f64,
        kind: String,
        reduce_only: bool,
        pnl: f64,
    },
}

/// The position as an alert shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PosText {
    pub account: String,
    pub inst: String,
    pub base: String,
    pub dir: Dir,
    pub qty: f64,
    pub entry: f64,
    pub upl: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TripText {
    pub account: String,
    pub inst: String,
    pub dir: Dir,
    pub held_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Alert {
    pub rule: String,
    pub key: String,
    pub ts: i64,
    pub message: Message,
}

pub fn day_start(ms: i64, offset_min: i32) -> i64 {
    let off = offset_min as i64 * MINUTE;
    (ms + off).div_euclid(DAY) * DAY - off
}

struct Emitter<'a> {
    sent: &'a mut BTreeMap<String, i64>,
    now: i64,
    out: Vec<Alert>,
}

impl Emitter<'_> {
    /// Once per key, or again after `remind_ms`.
    fn emit(&mut self, rule: &str, key: String, remind_ms: Option<i64>, message: Message) {
        if let Some(last) = self.sent.get(&key) {
            match remind_ms {
                Some(r) if self.now - last >= r => {}
                _ => return,
            }
        }
        self.sent.insert(key.clone(), self.now);
        self.out.push(Alert {
            rule: rule.into(),
            key,
            ts: self.now,
            message,
        });
    }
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

/// Check a snapshot. Returns the alerts to send and the trips that closed since the last check
/// (their result is not known yet: pass it to `on_close` once the exchange reports it).
pub fn evaluate(
    state: &mut LiveState,
    snap: &Snapshot,
    r: &RuleSettings,
    names: &BTreeMap<i64, String>,
) -> (Vec<Alert>, Vec<LiveTrip>) {
    let now = snap.ts;
    let day = day_start(now, r.tz_offset_min);
    if state.day != day {
        state.day = day;
        state.day_stop_hit = false;
    }
    let name = |a: i64| names.get(&a).cloned().unwrap_or_default();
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
    let mut e = Emitter {
        sent: &mut state.sent,
        now,
        out: Vec::new(),
    };
    let en = &r.enabled;
    let max_loss = r.max_loss_usd;
    let mut total_risk = 0.0;
    for (k, t) in state.trips.iter_mut() {
        if snap.failed.contains(&t.account) {
            continue;
        }
        let (frac, loss) = stop_view(
            t.dir,
            t.entry,
            t.qty,
            by_trip.get(k).map(Vec::as_slice).unwrap_or(&[]),
        );
        t.stop_frac = frac;
        t.stop_loss = loss;
        if frac >= 0.99 && t.first_full_ms.is_none() {
            t.first_full_ms = Some(now);
        }
        if t.first_stop.is_none() {
            t.first_stop = first_loss_stop(
                t.dir,
                t.entry,
                by_trip.get(k).map(Vec::as_slice).unwrap_or(&[]),
            );
        }
        total_risk += loss;
        let age = now - t.opened_ms;
        let tid = t.id();
        let pos = PosText {
            account: name(t.account),
            inst: t.inst.clone(),
            base: t.base.clone(),
            dir: t.dir,
            qty: t.qty,
            entry: t.entry,
            upl: t.upl,
        };
        if en.no_stop && frac < 0.99 && age as f64 >= r.no_stop_grace_min * MINUTE as f64 {
            e.emit(
                "no_stop",
                format!("no_stop|{tid}"),
                Some((r.remind_min * MINUTE as f64) as i64),
                Message::NoStop {
                    pos: pos.clone(),
                    covered: frac,
                    age_ms: age,
                },
            );
        }
        if en.risk_cap && loss > max_loss * 1.05 {
            e.emit(
                "risk_cap",
                format!("risk_cap|{tid}|{}", (loss / 10.0).round()),
                None,
                Message::RiskCap {
                    pos: pos.clone(),
                    loss,
                    limit: max_loss,
                },
            );
        }
        if en.add_loser && t.qty > t.last_qty * 1.01 && t.last_upl < 0.0 {
            e.emit(
                "add_loser",
                format!("add_loser|{tid}|{:.6}", t.qty),
                None,
                Message::AddLoser {
                    pos: pos.clone(),
                    from: t.last_qty,
                    to: t.qty,
                    upl_before: t.last_upl,
                },
            );
        }
        if en.long_hold && age as f64 >= r.max_hold_hours * HOUR as f64 {
            e.emit(
                "long_hold",
                format!("long_hold|{tid}"),
                None,
                Message::LongHold {
                    pos,
                    age_ms: age,
                    limit_h: r.max_hold_hours,
                },
            );
        }
        t.last_qty = t.qty;
        t.last_upl = t.upl;
        t.max_qty = t.max_qty.max(t.qty);
        t.max_notional = t.max_notional.max(t.notional);
    }

    for k in &new {
        let Some(t) = state.trips.get(k) else {
            continue;
        };
        let tid = t.id();
        let pos = PosText {
            account: name(t.account),
            inst: t.inst.clone(),
            base: t.base.clone(),
            dir: t.dir,
            qty: t.qty,
            entry: t.entry,
            upl: t.upl,
        };
        let same: Vec<&LiveTrip> = state.trips.values().filter(|x| x.dir == t.dir).collect();
        if en.crowded && same.len() > r.max_same_direction as usize {
            let others = same
                .iter()
                .filter(|x| x.key != t.key)
                .map(|x| x.inst.clone())
                .collect();
            e.emit(
                "crowded",
                format!("crowded|{tid}"),
                None,
                Message::Crowded {
                    pos: pos.clone(),
                    count: same.len(),
                    limit: r.max_same_direction,
                    others,
                },
            );
        }
        if en.off_list
            && !r.watchlist.is_empty()
            && !r.watchlist.iter().any(|w| w.eq_ignore_ascii_case(&t.base))
        {
            e.emit(
                "off_list",
                format!("off_list|{tid}"),
                None,
                Message::OffList { pos: pos.clone() },
            );
        }
        if en.daily_limit && state.day_stop_hit {
            e.emit(
                "daily_limit",
                format!("after_stop|{tid}"),
                None,
                Message::AfterDailyLimit { pos: pos.clone() },
            );
        }
        if let Some((win_ts, win_size)) = state.last_win {
            let after = t.opened_ms - win_ts;
            if en.win_rush && after < (r.cooldown_after_win_min * MINUTE as f64) as i64 {
                e.emit(
                    "win_rush",
                    format!("win_rush|{tid}"),
                    None,
                    Message::WinRush {
                        pos,
                        after_ms: after.max(0),
                        size: t.notional,
                        win_size,
                    },
                );
            }
        }
    }

    let cap = r.max_open_risk_mult * max_loss;
    if en.open_risk && total_risk > cap * 1.05 {
        e.emit(
            "open_risk",
            format!("open_risk|{day}|{}", (total_risk / 100.0).round()),
            None,
            Message::OpenRisk {
                total: total_risk,
                cap,
                mult: r.max_open_risk_mult,
            },
        );
    }
    let day_total: f64 = snap.day_pnl.values().sum();
    if snap.failed.is_empty() && day_total <= -r.daily_loss_limit_usd && !state.day_stop_hit {
        state.day_stop_hit = true;
        if en.daily_limit {
            e.emit(
                "daily_limit",
                format!("daily_stop|{day}"),
                None,
                Message::DailyLimit {
                    day_pnl: day_total,
                    limit: r.daily_loss_limit_usd,
                },
            );
        }
    }
    let alerts = e.out;
    state.sent.retain(|_, ts| now - *ts <= 3 * DAY);
    (alerts, closed)
}

/// Record a closed trip once its result is known (`pnl` None: the exchange never reported it).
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
    if pnl.is_some_and(|p| p > 0.0) {
        state.last_win = Some((closed_ms, t.max_notional));
    }
    let mut e = Emitter {
        sent: &mut state.sent,
        now: closed_ms,
        out: Vec::new(),
    };
    let trip = TripText {
        account: account_name.into(),
        inst: t.inst.clone(),
        dir: t.dir,
        held_ms: closed_ms - t.opened_ms,
    };
    let tid = t.id();
    if liquidated {
        if r.enabled.liquidation {
            e.emit(
                "liquidation",
                format!("liquidated|{tid}"),
                None,
                Message::Liquidated { trip, pnl },
            );
        }
    } else if let Some(p) = pnl {
        if r.enabled.loss_cap && p < -r.max_loss_usd {
            e.emit(
                "loss_cap",
                format!("loss_cap|{tid}"),
                None,
                Message::LossCap {
                    trip,
                    pnl: p,
                    limit: r.max_loss_usd,
                },
            );
        }
    }
    e.out
}

// ---------------------------------------------------------------- text

fn usd(v: f64) -> String {
    let sign = if v > 0.0 {
        "+"
    } else if v < 0.0 {
        "-"
    } else {
        ""
    };
    let a = v.abs();
    let s = if a >= 100.0 {
        format!("{a:.0}")
    } else {
        format!("{a:.2}")
    };
    // thousands separators on the integer part
    let (int, frac) = s
        .split_once('.')
        .map(|(i, f)| (i.to_string(), format!(".{f}")))
        .unwrap_or((s.clone(), String::new()));
    let mut grouped = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{sign}{grouped}{frac}")
}

fn num(v: f64) -> String {
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    // keep about six significant digits
    if v.abs() >= 1000.0 {
        format!("{v:.1}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    } else {
        s.to_string()
    }
}

fn dur(ms: i64, zh: bool) -> String {
    let h = ms as f64 / HOUR as f64;
    match (h >= 48.0, h >= 1.0, zh) {
        (true, _, true) => format!("{:.1} 天", h / 24.0),
        (true, _, false) => format!("{:.1} days", h / 24.0),
        (false, true, true) => format!("{h:.1} 小时"),
        (false, true, false) => format!("{h:.1} h"),
        (false, false, true) => format!("{} 分钟", ms / MINUTE),
        (false, false, false) => format!("{} min", ms / MINUTE),
    }
}

fn dir_text(d: Dir, zh: bool) -> &'static str {
    match (d, zh) {
        (Dir::Long, true) => "多",
        (Dir::Short, true) => "空",
        (Dir::Long, false) => "long",
        (Dir::Short, false) => "short",
    }
}

fn pos_text(p: &PosText, zh: bool) -> String {
    if zh {
        format!(
            "{} {} {} {} {} @ {}，浮盈 {}",
            p.account,
            p.inst,
            dir_text(p.dir, zh),
            num(p.qty),
            p.base,
            num(p.entry),
            usd(p.upl)
        )
    } else {
        format!(
            "{} {} {} {} {} @ {}, unrealized {}",
            p.account,
            p.inst,
            dir_text(p.dir, zh),
            num(p.qty),
            p.base,
            num(p.entry),
            usd(p.upl)
        )
    }
}

fn trip_text(t: &TripText, zh: bool) -> String {
    format!("{} {} {}", t.account, t.inst, dir_text(t.dir, zh))
}

/// The alert as one line of text.
pub fn render(m: &Message, lang: &str) -> String {
    let zh = lang == "zh";
    match m {
        Message::EquityFloor {
            account,
            equity,
            floor,
        } => {
            if zh {
                format!(
                    "🛑 {account} 权益 ${} 已到下限 ${}，暂停交易并复盘",
                    usd(*equity).trim_start_matches('+'),
                    usd(*floor).trim_start_matches('+')
                )
            } else {
                format!(
                    "🛑 {account} equity ${} is at the floor ${}: stop trading and review",
                    usd(*equity).trim_start_matches('+'),
                    usd(*floor).trim_start_matches('+')
                )
            }
        }
        Message::Custom { rule, text } => {
            if zh {
                format!("{rule}：{text}")
            } else {
                format!("{rule}: {text}")
            }
        }
        Message::NoStop {
            pos,
            covered,
            age_ms,
        } => {
            let what = match (*covered == 0.0, zh) {
                (true, true) => "没有止损单".to_string(),
                (true, false) => "No stop".to_string(),
                (false, true) => format!("止损只覆盖 {:.0}% 仓位", covered * 100.0),
                (false, false) => {
                    format!("Stops cover only {:.0}% of the position", covered * 100.0)
                }
            };
            if zh {
                format!(
                    "⚠️ {what}：{}（已开仓 {}）",
                    pos_text(pos, zh),
                    dur(*age_ms, zh)
                )
            } else {
                format!(
                    "⚠️ {what}: {} (open for {})",
                    pos_text(pos, zh),
                    dur(*age_ms, zh)
                )
            }
        }
        Message::RiskCap { pos, loss, limit } => {
            if zh {
                format!(
                    "⚠️ 止损处亏损 {}，超过单笔上限 {}：{}。减仓或把止损挪近",
                    usd(-loss),
                    usd(*limit).trim_start_matches('+'),
                    pos_text(pos, zh)
                )
            } else {
                format!("⚠️ Loss at the stop is {}, above the per-trade limit of {}: {}. Cut the size or move the stop closer", usd(-loss), usd(*limit).trim_start_matches('+'), pos_text(pos, zh))
            }
        }
        Message::AddLoser {
            pos,
            from,
            to,
            upl_before,
        } => {
            if zh {
                format!(
                    "⚠️ 浮亏时加仓：{} {} {} 从 {} 加到 {} {}，加仓前浮盈 {}",
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh),
                    num(*from),
                    num(*to),
                    pos.base,
                    usd(*upl_before)
                )
            } else {
                format!(
                    "⚠️ Added to a loser: {} {} {} from {} to {} {}, unrealized before {}",
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh),
                    num(*from),
                    num(*to),
                    pos.base,
                    usd(*upl_before)
                )
            }
        }
        Message::LongHold {
            pos,
            age_ms,
            limit_h,
        } => {
            if zh {
                format!(
                    "⏰ 持仓已满 {}（上限 {limit_h} 小时）：{}",
                    dur(*age_ms, zh),
                    pos_text(pos, zh)
                )
            } else {
                format!(
                    "⏰ Held for {} (limit {limit_h} h): {}",
                    dur(*age_ms, zh),
                    pos_text(pos, zh)
                )
            }
        }
        Message::Crowded {
            pos,
            count,
            limit,
            others,
        } => {
            if zh {
                format!(
                    "⚠️ 同方向已有 {count} 个{}单（上限 {limit}）：新开 {} {}。现有：{}",
                    dir_text(pos.dir, zh),
                    pos.account,
                    pos.inst,
                    others.join(", ")
                )
            } else {
                format!(
                    "⚠️ {count} {} positions open (limit {limit}): new {} {}. Already open: {}",
                    dir_text(pos.dir, zh),
                    pos.account,
                    pos.inst,
                    others.join(", ")
                )
            }
        }
        Message::OffList { pos } => {
            if zh {
                format!(
                    "ℹ️ 不在你的品种列表里：{} {} {}",
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh)
                )
            } else {
                format!(
                    "ℹ️ Not on your instrument list: {} {} {}",
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh)
                )
            }
        }
        Message::AfterDailyLimit { pos } => {
            if zh {
                format!(
                    "🛑 今天已到单日亏损上限，又开了新仓：{} {} {}",
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh)
                )
            } else {
                format!(
                    "🛑 Today's loss limit was reached and a new position opened: {} {} {}",
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh)
                )
            }
        }
        Message::WinRush {
            pos,
            after_ms,
            size,
            win_size,
        } => {
            let bigger = *size > win_size * 1.05;
            if zh {
                let extra = if bigger {
                    format!(
                        "，仓位 {} 比上一笔 {} 更大",
                        usd(*size).trim_start_matches('+'),
                        usd(*win_size).trim_start_matches('+')
                    )
                } else {
                    String::new()
                };
                format!(
                    "⚠️ 盈利平仓后 {} 就开新仓：{} {} {}{extra}",
                    dur(*after_ms, zh),
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh)
                )
            } else {
                let extra = if bigger {
                    format!(
                        ", size {} is bigger than the winner's {}",
                        usd(*size).trim_start_matches('+'),
                        usd(*win_size).trim_start_matches('+')
                    )
                } else {
                    String::new()
                };
                format!(
                    "⚠️ New position {} after a winning trade: {} {} {}{extra}",
                    dur(*after_ms, zh),
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh)
                )
            }
        }
        Message::OpenRisk { total, cap, mult } => {
            if zh {
                format!(
                    "⚠️ 所有止损合计风险 {}，超过 {}（{mult} 倍单笔上限）",
                    usd(*total).trim_start_matches('+'),
                    usd(*cap).trim_start_matches('+')
                )
            } else {
                format!(
                    "⚠️ All stops together risk {}, above {} ({mult}× the per-trade limit)",
                    usd(*total).trim_start_matches('+'),
                    usd(*cap).trim_start_matches('+')
                )
            }
        }
        Message::DailyLimit { day_pnl, limit } => {
            if zh {
                format!(
                    "🛑 今日已实现 {}，到了单日亏损上限 {}：今天停手",
                    usd(*day_pnl),
                    usd(*limit).trim_start_matches('+')
                )
            } else {
                format!(
                    "🛑 Realized today: {}, at the daily loss limit of {}. Stop for today",
                    usd(*day_pnl),
                    usd(*limit).trim_start_matches('+')
                )
            }
        }
        Message::LossCap { trip, pnl, limit } => {
            if zh {
                format!(
                    "⚠️ 单笔亏损 {} 超过上限 {}：{}，持仓 {}",
                    usd(*pnl),
                    usd(*limit).trim_start_matches('+'),
                    trip_text(trip, zh),
                    dur(trip.held_ms, zh)
                )
            } else {
                format!(
                    "⚠️ Loss of {} is above the per-trade limit of {}: {}, held {}",
                    usd(*pnl),
                    usd(*limit).trim_start_matches('+'),
                    trip_text(trip, zh),
                    dur(trip.held_ms, zh)
                )
            }
        }
        Message::Liquidated { trip, pnl } => {
            let r = pnl.map(usd).unwrap_or_else(|| "?".into());
            if zh {
                format!(
                    "💥 被强平：{}，结果 {r}，持仓 {}",
                    trip_text(trip, zh),
                    dur(trip.held_ms, zh)
                )
            } else {
                format!(
                    "💥 Liquidated: {}, result {r}, held {}",
                    trip_text(trip, zh),
                    dur(trip.held_ms, zh)
                )
            }
        }
        Message::LiquidationFill {
            account,
            inst,
            side,
            qty,
            px,
        } => {
            if zh {
                format!(
                    "💥 强平成交：{account} {inst} {} {} @ {}",
                    if side == "buy" { "买" } else { "卖" },
                    num(*qty),
                    num(*px)
                )
            } else {
                format!(
                    "💥 Liquidation fill: {account} {inst} {side} {} @ {}",
                    num(*qty),
                    num(*px)
                )
            }
        }
        Message::RiskLevel { account, level } => {
            let zh_level = match level.as_str() {
                "MARGIN_CALL" => "追加保证金",
                "SUPPLY_MARGIN" => "保证金不足",
                "REDUCE_ONLY" => "只能减仓",
                _ => "强平中",
            };
            if zh {
                format!("🚨 {account} 账户风险等级：{zh_level}")
            } else {
                format!("🚨 {account} account risk level: {level}")
            }
        }
        Message::NearLiquidation {
            account,
            inst,
            mark,
            liq,
        } => {
            if zh {
                format!(
                    "🚨 接近强平：{account} {inst}，标记价 {}，强平价 {}",
                    num(*mark),
                    num(*liq)
                )
            } else {
                format!(
                    "🚨 Near liquidation: {account} {inst}, mark {}, liquidation price {}",
                    num(*mark),
                    num(*liq)
                )
            }
        }
        Message::OrderUpdate {
            account,
            inst,
            side,
            status,
            qty,
            px,
            kind,
            reduce_only,
            pnl,
        } => {
            let st = match (status.as_str(), zh) {
                ("new", true) => "挂单",
                ("filled", true) => "成交",
                ("canceled", true) => "撤单",
                ("new", false) => "New order",
                ("filled", false) => "Filled",
                ("canceled", false) => "Cancelled",
                (s, _) => s,
            };
            let side = match (side.as_str(), zh) {
                ("buy", true) => "买",
                ("sell", true) => "卖",
                (s, _) => s,
            };
            let reduce = match (*reduce_only, zh) {
                (true, true) => "（只减仓）",
                (true, false) => " (reduce only)",
                _ => "",
            };
            let result = if status == "filled" && *pnl != 0.0 {
                if zh {
                    format!("，盈亏 {}", usd(*pnl))
                } else {
                    format!(", result {}", usd(*pnl))
                }
            } else {
                String::new()
            };
            format!(
                "{st}{}{account} {inst} {side} {} @ {} {kind}{reduce}{result}",
                if zh { "：" } else { ": " },
                num(*qty),
                num(*px)
            )
        }
    }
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
    fn money_text() {
        assert_eq!(usd(-1234.5), "-1,234");
        assert_eq!(usd(12.345), "+12.35");
        assert_eq!(usd(0.0), "0.00");
    }
}
