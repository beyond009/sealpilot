//! The live rule checks. Pure: the caller tracks the positions (the monitor's data plane, or `live.pass@1`), keeps
//! [`RuleState`] between calls and sends what comes back.
//!
//! - [`check_pass`]: one pass over the open positions (stops, risk at the stop, adding to a loser, hold time,
//!   crowding, the instrument list, the daily limit, re-entry after a win, total risk).
//! - [`on_close`]: a position closed and its result is known (per-trade loss cap, liquidation, the last win).
//! - [`on_stream`]: what a private stream reported (liquidation fills, near-liquidation, account risk level).
//!
//! Every alert has a key; an alert goes out once per key, or again after the rule's reminder interval.

use crate::msg::{Alert, Message, PosText, TripText};
use crate::{Dir, RuleSettings, DAY, HOUR, MINUTE};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// A tracked position (the monitor's `LiveTrip`; `live.pass@1` carries the same JSON).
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
    /// Size and unrealized result at the previous pass (the rules compare them with now).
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
    /// The trip's id in alert keys: `<key>|<opened_ms>` (also the `trade.opened@1` key).
    pub fn id(&self) -> String {
        format!("{}|{}", self.key, self.opened_ms)
    }

    fn pos(&self, name: String) -> PosText {
        PosText {
            account: name,
            inst: self.inst.clone(),
            base: self.base.clone(),
            dir: self.dir,
            qty: self.qty,
            entry: self.entry,
            upl: self.upl,
        }
    }
}

/// What the rules remember between passes. The monitor keeps it inside its live state (same JSON field names);
/// `rules.core` keeps it in its own storage.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleState {
    /// Alert key → when it was last sent.
    pub sent: BTreeMap<String, i64>,
    /// Close time and largest size of the last winning trade.
    pub last_win: Option<(i64, f64)>,
    /// Start of the current trading day (ms).
    pub day: i64,
    pub day_stop_hit: bool,
}

/// One pass of the monitor, as the rules see it.
#[derive(Debug, Clone, Copy)]
pub struct Pass<'a> {
    pub now: i64,
    /// Start of the trading day.
    pub day: i64,
    /// Open positions after this pass, with stops worked out and `last_qty` / `last_upl` still from the previous
    /// pass.
    pub trips: &'a BTreeMap<String, LiveTrip>,
    /// Keys of positions first seen in this pass.
    pub new: &'a [String],
    /// Accounts that could not be read (their positions are not judged).
    pub failed: &'a BTreeSet<i64>,
    /// Realized result since the start of the trading day, per account.
    pub day_pnl: &'a BTreeMap<i64, f64>,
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

/// Moves to the pass's trading day: a new day clears the daily stop.
pub fn roll_day(st: &mut RuleState, day: i64) {
    if st.day != day {
        st.day = day;
        st.day_stop_hit = false;
    }
}

/// The rules over one pass. `names`: account id → the name alerts show.
pub fn check_pass(
    st: &mut RuleState,
    p: &Pass,
    r: &RuleSettings,
    names: &BTreeMap<i64, String>,
) -> Vec<Alert> {
    let now = p.now;
    let day = p.day;
    roll_day(st, day);
    let name = |a: i64| names.get(&a).cloned().unwrap_or_default();
    let mut e = Emitter {
        sent: &mut st.sent,
        now,
        out: Vec::new(),
    };
    let en = &r.enabled;
    let max_loss = r.max_loss_usd;
    let mut total_risk = 0.0;
    for t in p.trips.values() {
        if p.failed.contains(&t.account) {
            continue;
        }
        let (frac, loss) = (t.stop_frac, t.stop_loss);
        total_risk += loss;
        let age = now - t.opened_ms;
        let tid = t.id();
        let pos = t.pos(name(t.account));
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
    }

    for k in p.new {
        let Some(t) = p.trips.get(k) else {
            continue;
        };
        let tid = t.id();
        let pos = t.pos(name(t.account));
        let same: Vec<&LiveTrip> = p.trips.values().filter(|x| x.dir == t.dir).collect();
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
        if en.daily_limit && st.day_stop_hit {
            e.emit(
                "daily_limit",
                format!("after_stop|{tid}"),
                None,
                Message::AfterDailyLimit { pos: pos.clone() },
            );
        }
        if let Some((win_ts, win_size)) = st.last_win {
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
    let day_total: f64 = p.day_pnl.values().sum();
    if p.failed.is_empty() && day_total <= -r.daily_loss_limit_usd && !st.day_stop_hit {
        st.day_stop_hit = true;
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
    st.sent.retain(|_, ts| now - *ts <= 3 * DAY);
    alerts
}

/// A closed position whose result is known (`pnl` None: the exchange never reported it). Remembers a win (for
/// re-entry after a win) and checks the per-trade loss cap and liquidation.
pub fn on_close(
    st: &mut RuleState,
    t: &LiveTrip,
    pnl: Option<f64>,
    liquidated: bool,
    r: &RuleSettings,
    account_name: &str,
) -> Vec<Alert> {
    let closed_ms = t.closed_ms.unwrap_or(t.opened_ms);
    if pnl.is_some_and(|p| p > 0.0) {
        st.last_win = Some((closed_ms, t.max_notional));
    }
    let mut e = Emitter {
        sent: &mut st.sent,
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

/// What a private stream reported, as far as the rules care.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamFact<'a> {
    /// An order filled (wholly or in part); `liquidation`: the exchange closed it.
    Fill {
        id: &'a str,
        inst: &'a str,
        side: &'a str,
        status: &'a str,
        filled: f64,
        avg: f64,
        liquidation: bool,
    },
    NearLiquidation {
        inst: &'a str,
        mark: f64,
        liq: f64,
    },
    RiskLevel {
        level: &'a str,
    },
}

/// Risk levels worth an alert.
pub const ALERT_RISK_LEVELS: &[&str] = &[
    "MARGIN_CALL",
    "SUPPLY_MARGIN",
    "REDUCE_ONLY",
    "ACTIVE_LIQUIDATION",
    "FORCE_LIQUIDATION",
];

/// The rule alerts of one stream event (liquidation fills, near-liquidation, risk levels), keyed as the monitor
/// keys them. Stream alerts are not remembered in [`RuleState`]: the alert store skips keys it already has (a
/// reconnecting stream may replay an order).
pub fn on_stream(
    account: i64,
    name: &str,
    ev: &StreamFact,
    now: i64,
    r: &RuleSettings,
) -> Option<Alert> {
    if !r.enabled.liquidation {
        return None;
    }
    match *ev {
        StreamFact::Fill {
            id,
            inst,
            side,
            status,
            filled,
            avg,
            liquidation,
        } if liquidation && matches!(status, "filled" | "partial") => Some(Alert {
            rule: "liquidation".into(),
            key: format!("liq_fill|{account}|{id}"),
            ts: now,
            message: Message::LiquidationFill {
                account: name.into(),
                inst: inst.into(),
                side: side.into(),
                qty: filled,
                px: avg,
            },
        }),
        StreamFact::NearLiquidation { inst, mark, liq } => Some(Alert {
            rule: "liquidation".into(),
            key: format!(
                "near_liq|{account}|{inst}|{}",
                crate::day_start(now, r.tz_offset_min)
            ),
            ts: now,
            message: Message::NearLiquidation {
                account: name.into(),
                inst: inst.into(),
                mark,
                liq,
            },
        }),
        StreamFact::RiskLevel { level } if ALERT_RISK_LEVELS.contains(&level) => Some(Alert {
            rule: "liquidation".into(),
            key: format!("risk|{account}|{level}|{}", now / 600_000),
            ts: now,
            message: Message::RiskLevel {
                account: name.into(),
                level: level.into(),
            },
        }),
        _ => None,
    }
}
