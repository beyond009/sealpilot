//! Trial period scorecard: the user trades by their rules for a while (a date range or a number of
//! trades, whichever comes first) and the scorecard judges two things from the trades: were the rules
//! kept, and did keeping them show an edge. Pure: everything is computed from the trades on demand.

use crate::history::tag_rules;
use crate::{Dir, RuleSettings, RuleSwitches, Trip};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Thresholds. The defaults are generic (the built-in rule defaults); the user sets their own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrialSettings {
    /// Largest net loss (fees and funding included) allowed on one trade, USD.
    pub max_loss_usd: f64,
    pub max_hold_hours: f64,
    /// No new position once the day's realized loss reaches this; None = 3 × `max_loss_usd`.
    pub daily_loss_limit_usd: Option<f64>,
    /// After a winning trade, no larger position for this long.
    pub cooldown_after_win_min: f64,
    /// A position must have a full stop within this many minutes of opening.
    pub stop_grace_min: f64,
    /// Profit factor after costs needed to show an edge.
    pub min_profit_factor: f64,
    /// Largest share of traded value filled as taker.
    pub max_taker_share: f64,
    /// Trades needed before the profit factor is judged.
    pub min_trades: u32,
    /// Alert when account equity falls below this; None = no alert.
    pub equity_floor_usd: Option<f64>,
}

impl Default for TrialSettings {
    fn default() -> Self {
        let r = RuleSettings::default();
        Self {
            max_loss_usd: r.max_loss_usd,
            max_hold_hours: r.max_hold_hours,
            daily_loss_limit_usd: None,
            cooldown_after_win_min: r.cooldown_after_win_min,
            stop_grace_min: r.no_stop_grace_min,
            min_profit_factor: 1.3,
            max_taker_share: 0.5,
            min_trades: 30,
            equity_floor_usd: None,
        }
    }
}

impl TrialSettings {
    pub fn daily_limit(&self) -> f64 {
        self.daily_loss_limit_usd.unwrap_or(self.max_loss_usd * 3.0)
    }

    pub fn problems(&self) -> Vec<&'static str> {
        let mut p = Vec::new();
        let pos = |x: f64| x.is_finite() && x > 0.0;
        if !pos(self.max_loss_usd) {
            p.push("max_loss_usd");
        }
        if !pos(self.max_hold_hours) {
            p.push("max_hold_hours");
        }
        if self.daily_loss_limit_usd.is_some_and(|x| !pos(x)) {
            p.push("daily_loss_limit_usd");
        }
        if !(self.cooldown_after_win_min.is_finite() && self.cooldown_after_win_min >= 0.0) {
            p.push("cooldown_after_win_min");
        }
        if !(self.stop_grace_min.is_finite() && self.stop_grace_min >= 0.0) {
            p.push("stop_grace_min");
        }
        if !pos(self.min_profit_factor) {
            p.push("min_profit_factor");
        }
        if !(self.max_taker_share > 0.0 && self.max_taker_share <= 1.0) {
            p.push("max_taker_share");
        }
        if self.min_trades == 0 {
            p.push("min_trades");
        }
        if self.equity_floor_usd.is_some_and(|x| !pos(x)) {
            p.push("equity_floor_usd");
        }
        p
    }

    /// The built-in history checks, with only the ones the scorecard uses switched on.
    fn rule_settings(&self) -> RuleSettings {
        RuleSettings {
            max_loss_usd: self.max_loss_usd,
            max_hold_hours: self.max_hold_hours,
            daily_loss_limit_usd: self.daily_limit(),
            cooldown_after_win_min: self.cooldown_after_win_min,
            enabled: RuleSwitches {
                no_stop: false,
                risk_cap: false,
                open_risk: false,
                add_loser: true,
                long_hold: true,
                crowded: false,
                win_rush: true,
                daily_limit: true,
                loss_cap: true,
                liquidation: false,
                off_list: false,
            },
            ..RuleSettings::default()
        }
    }
}

/// What the user set up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrialSpec {
    pub start_ms: i64,
    pub end_ms: i64,
    pub target_trades: u32,
    /// Accounts counted; empty = all.
    pub accounts: Vec<i64>,
    pub settings: TrialSettings,
}

/// Execution metrics, then result metrics, in display order.
pub const METRICS: &[&str] = &[
    "stop_cover",
    "loss_cap",
    "long_hold",
    "add_loser",
    "daily_limit",
    "win_rush",
    "profit_factor",
    "taker_share",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// At target (so far).
    Ok,
    /// Missed.
    Missed,
    /// Too few trades to judge.
    Insufficient,
    /// No data for it yet.
    NotMeasured,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Metric {
    pub id: &'static str,
    /// "execution" or "result".
    pub kind: &'static str,
    /// Execution: violations (0 is the target). Stop cover: share of positions covered in time.
    /// Profit factor: None when no losing trade. Taker share: 0..1.
    pub value: Option<f64>,
    /// The line to meet: 0 violations, 1.0 cover, the profit factor, the largest taker share.
    pub target: f64,
    /// Trades the value is based on.
    pub sample: usize,
    pub status: Status,
}

/// One broken rule on one trade.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Violation {
    pub rule: &'static str,
    pub account: i64,
    pub key: String,
    pub inst: String,
    pub base: String,
    pub dir: Dir,
    pub opened_ms: i64,
    pub closed_ms: i64,
    pub net: f64,
    /// Times the rule was broken on this trade (adds to a loser can be several).
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Rules kept and an edge shown.
    Pass,
    /// A rule was broken.
    Fail,
    /// Rules kept, no edge (yet).
    NoEdge,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Verdict {
    pub outcome: Outcome,
    /// Metrics not at their line.
    pub missed: Vec<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Scorecard {
    pub trades: usize,
    pub target_trades: u32,
    pub start_ms: i64,
    pub end_ms: i64,
    pub now: i64,
    /// Ended by the date or by the number of trades.
    pub finished: bool,
    pub ended_by: Option<&'static str>,
    pub net: f64,
    pub wins: usize,
    pub metrics: Vec<Metric>,
    /// Newest first.
    pub violations: Vec<Violation>,
    /// Trades without fill details (adds and taker share unknown).
    pub no_fill_details: usize,
    pub verdict: Option<Verdict>,
}

/// What the monitor saw of one position's stops, recorded when the position closed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoverRecord {
    pub account: i64,
    pub base: String,
    pub dir: Dir,
    /// Open time as the exchange reported it on the live position.
    pub opened_ms: i64,
    /// When the monitor first saw the position.
    pub first_seen: i64,
    /// When stops first covered the whole position; None if they never did.
    pub first_full_ms: Option<i64>,
}

/// Every position the monitor watched. A trade with no record here was not watched (unknown).
pub type StopCover = Vec<CoverRecord>;

/// The live open time and the history's first fill can differ by a little.
const COVER_MATCH_MS: i64 = 3 * 60_000;

fn cover_of<'a>(cover: &'a StopCover, account: i64, t: &Trip) -> Option<&'a CoverRecord> {
    cover
        .iter()
        .filter(|r| r.account == account && r.base == t.base && r.dir == t.dir)
        .filter(|r| (r.opened_ms - t.opened_ms).abs() <= COVER_MATCH_MS)
        .min_by_key(|r| (r.opened_ms - t.opened_ms).abs())
}

/// The trades a trial counts: of its accounts, opened inside the period (not carried over from
/// before the start), the first `target_trades` by open time.
pub fn counted<'a>(spec: &TrialSpec, trips: &'a [(i64, Trip)]) -> Vec<&'a (i64, Trip)> {
    let mut v: Vec<&(i64, Trip)> = trips
        .iter()
        .filter(|(a, t)| {
            (spec.accounts.is_empty() || spec.accounts.contains(a))
                && !t.carried
                && t.opened_ms >= spec.start_ms
                && t.opened_ms <= spec.end_ms
        })
        .collect();
    v.sort_by_key(|(_, t)| (t.opened_ms, t.closed_ms));
    v.truncate(spec.target_trades as usize);
    v
}

pub fn score(
    spec: &TrialSpec,
    trips: &[(i64, Trip)],
    cover: Option<&StopCover>,
    now: i64,
    tz_offset_min: i32,
) -> Scorecard {
    let s = &spec.settings;
    let mine: Vec<&(i64, Trip)> = trips
        .iter()
        .filter(|(a, _)| spec.accounts.is_empty() || spec.accounts.contains(a))
        .collect();
    // The checks look at earlier trades too (the loss of the day, the last win), so they run over
    // all of the accounts' trades; only the counted ones are reported.
    let refs: Vec<&Trip> = mine.iter().map(|(_, t)| t).collect();
    let tags = tag_rules(&refs, &s.rule_settings(), tz_offset_min);
    let tag_of: BTreeMap<(i64, &str), &Vec<&'static str>> = mine
        .iter()
        .zip(&tags)
        .map(|((a, t), tg)| ((*a, t.key.as_str()), tg))
        .collect();
    let chosen = counted(spec, trips);
    let n = chosen.len();
    let ended_by = if n >= spec.target_trades as usize {
        Some("trades")
    } else if now >= spec.end_ms {
        Some("date")
    } else {
        None
    };

    let mut violations = Vec::new();
    let mut counts: BTreeMap<&str, u32> = BTreeMap::new();
    let mut no_facts = 0;
    for (a, t) in &chosen {
        if t.facts.is_none() {
            no_facts += 1;
        }
        let tg = tag_of
            .get(&(*a, t.key.as_str()))
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        for &rule in tg {
            let count = match rule {
                "add_loser" => t.facts.as_ref().map_or(1, |f| f.adds_loser.max(1)),
                _ => 1,
            };
            *counts.entry(rule).or_insert(0) += count;
            violations.push(violation(rule, *a, t, count));
        }
    }

    let mut metrics = Vec::new();
    // Stop cover: only positions the monitor watched.
    let grace = (s.stop_grace_min * 60_000.0) as i64;
    let mut known = 0;
    let mut covered = 0;
    if let Some(cover) = cover {
        for (a, t) in &chosen {
            let Some(r) = cover_of(cover, *a, t) else {
                continue;
            };
            let opened = r.opened_ms.min(t.opened_ms);
            let in_time = r.first_full_ms.is_some_and(|f| f - opened <= grace);
            // First seen after the grace period with no stop by then: the monitor cannot tell.
            if !in_time && r.first_seen - opened > grace {
                continue;
            }
            known += 1;
            if in_time {
                covered += 1;
            } else {
                *counts.entry("stop_cover").or_insert(0) += 1;
                violations.push(violation("stop_cover", *a, t, 1));
            }
        }
    }
    metrics.push(Metric {
        id: "stop_cover",
        kind: "execution",
        value: (known > 0).then(|| covered as f64 / known as f64),
        target: 1.0,
        sample: known,
        status: if known == 0 {
            Status::NotMeasured
        } else if covered == known {
            Status::Ok
        } else {
            Status::Missed
        },
    });
    for id in [
        "loss_cap",
        "long_hold",
        "add_loser",
        "daily_limit",
        "win_rush",
    ] {
        let c = counts.get(id).copied().unwrap_or(0);
        let sample = if id == "add_loser" { n - no_facts } else { n };
        metrics.push(Metric {
            id,
            kind: "execution",
            value: Some(c as f64),
            target: 0.0,
            sample,
            status: if sample == 0 {
                Status::NotMeasured
            } else if c == 0 {
                Status::Ok
            } else {
                Status::Missed
            },
        });
    }

    // Results, after fees and funding.
    let won: f64 = chosen.iter().map(|(_, t)| t.net).filter(|x| *x > 0.0).sum();
    let lost: f64 = -chosen
        .iter()
        .map(|(_, t)| t.net)
        .filter(|x| *x < 0.0)
        .sum::<f64>();
    let pf = (lost > 0.0).then(|| won / lost);
    metrics.push(Metric {
        id: "profit_factor",
        kind: "result",
        value: pf,
        target: s.min_profit_factor,
        sample: n,
        status: if n < s.min_trades as usize {
            Status::Insufficient
        } else if pf.is_none_or(|p| p >= s.min_profit_factor) && won > 0.0 {
            Status::Ok
        } else {
            Status::Missed
        },
    });
    let (mut taker_value, mut value) = (0.0, 0.0);
    for (_, t) in &chosen {
        if let Some(f) = &t.facts {
            taker_value += f.taker_share * t.notional;
            value += t.notional;
        }
    }
    let taker = (value > 0.0).then(|| taker_value / value);
    metrics.push(Metric {
        id: "taker_share",
        kind: "result",
        value: taker,
        target: s.max_taker_share,
        sample: n - no_facts,
        status: match taker {
            None => Status::NotMeasured,
            Some(x) if x < s.max_taker_share => Status::Ok,
            Some(_) => Status::Missed,
        },
    });

    violations.sort_by_key(|v| std::cmp::Reverse((v.opened_ms, v.closed_ms)));
    let verdict = ended_by.map(|_| verdict_of(&metrics));
    Scorecard {
        trades: n,
        target_trades: spec.target_trades,
        start_ms: spec.start_ms,
        end_ms: spec.end_ms,
        now,
        finished: ended_by.is_some(),
        ended_by,
        net: chosen.iter().map(|(_, t)| t.net).sum(),
        wins: chosen.iter().filter(|(_, t)| t.net > 0.0).count(),
        metrics,
        violations,
        no_fill_details: no_facts,
        verdict,
    }
}

fn violation(rule: &'static str, account: i64, t: &Trip, count: u32) -> Violation {
    Violation {
        rule,
        account,
        key: t.key.clone(),
        inst: t.inst.clone(),
        base: t.base.clone(),
        dir: t.dir,
        opened_ms: t.opened_ms,
        closed_ms: t.closed_ms,
        net: t.net,
        count,
    }
}

/// Pass: every rule kept and an edge. Fail: a rule broken (the result lines are listed too).
/// No edge: rules kept, but the results are not there (or too few trades to say).
pub fn verdict_of(metrics: &[Metric]) -> Verdict {
    let missed_exec: Vec<&'static str> = metrics
        .iter()
        .filter(|m| m.kind == "execution" && m.status == Status::Missed)
        .map(|m| m.id)
        .collect();
    let missed_result: Vec<&'static str> = metrics
        .iter()
        .filter(|m| m.kind == "result" && matches!(m.status, Status::Missed | Status::Insufficient))
        .map(|m| m.id)
        .collect();
    let outcome = if !missed_exec.is_empty() {
        Outcome::Fail
    } else if !missed_result.is_empty() {
        Outcome::NoEdge
    } else {
        Outcome::Pass
    };
    Verdict {
        outcome,
        missed: missed_exec.into_iter().chain(missed_result).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FillFacts;

    const H: i64 = 3_600_000;

    fn trip(key: &str, open_h: i64, close_h: i64, net: f64) -> Trip {
        Trip {
            key: key.into(),
            inst: "BTC-USDT-SWAP".into(),
            base: "BTC".into(),
            dir: Dir::Long,
            opened_ms: open_h * H,
            closed_ms: close_h * H,
            entry_px: 100.0,
            exit_px: 101.0,
            max_qty: 1.0,
            notional: 1000.0,
            gross: net,
            fee: 0.0,
            funding: 0.0,
            net,
            liquidated: false,
            carried: false,
            leverage: None,
            facts: Some(FillFacts {
                fills: 2,
                orders: 2,
                taker_share: 0.2,
                adds: 0,
                adds_loser: 0,
            }),
        }
    }

    fn spec(start_h: i64, end_h: i64, target: u32) -> TrialSpec {
        TrialSpec {
            start_ms: start_h * H,
            end_ms: end_h * H,
            target_trades: target,
            accounts: vec![1],
            settings: TrialSettings {
                max_loss_usd: 100.0,
                max_hold_hours: 10.0,
                min_trades: 3,
                ..TrialSettings::default()
            },
        }
    }

    fn metric<'a>(c: &'a Scorecard, id: &str) -> &'a Metric {
        c.metrics.iter().find(|m| m.id == id).unwrap()
    }

    #[test]
    fn counts_only_trades_opened_inside_the_period_and_stops_at_the_target() {
        let trips = vec![
            (1, trip("before", 0, 20, -500.0)), // opened before the start: not counted
            (1, trip("a", 11, 12, 50.0)),
            (2, trip("other", 12, 13, -900.0)), // another account
            (1, trip("b", 13, 14, -20.0)),
            (1, trip("c", 15, 16, 40.0)),
            (1, trip("d", 17, 18, -200.0)), // past the target of 3
        ];
        let c = score(&spec(10, 1000, 3), &trips, None, 100 * H, 0);
        assert_eq!(c.trades, 3);
        assert!(c.finished);
        assert_eq!(c.ended_by, Some("trades"));
        assert_eq!(c.net, 70.0);
        assert!(c.violations.is_empty());
        let pf = metric(&c, "profit_factor");
        assert_eq!(pf.value, Some(4.5));
        assert_eq!(pf.status, Status::Ok);
        assert_eq!(metric(&c, "stop_cover").status, Status::NotMeasured);
        let v = c.verdict.unwrap();
        assert_eq!(v.outcome, Outcome::Pass);
    }

    #[test]
    fn counts_each_broken_rule() {
        let mut add = trip("add", 11, 12, -30.0);
        add.facts.as_mut().unwrap().adds_loser = 2;
        let trips = vec![
            (1, trip("big", 10, 11, -150.0)), // loss cap
            (1, trip("long", 12, 30, 10.0)),  // held 18 h
            (1, add),                         // two adds to a loser
            (1, trip("win", 31, 32, 80.0)),
            (1, trip("rush", 32, 33, 5.0)), // right after a win, but not larger
        ];
        let mut rush = trips[4].1.clone();
        rush.key = "rush2".into();
        rush.notional = 5000.0;
        rush.opened_ms = 32 * H + 60_000;
        let mut all = trips.clone();
        all.push((1, rush));
        let c = score(&spec(10, 1000, 100), &all, None, 40 * H, 0);
        assert!(!c.finished);
        assert!(c.verdict.is_none());
        let v = |id| metric(&c, id).value.unwrap();
        assert_eq!(v("loss_cap"), 1.0);
        assert_eq!(v("long_hold"), 1.0);
        assert_eq!(v("add_loser"), 2.0);
        assert_eq!(v("win_rush"), 1.0);
        assert_eq!(v("daily_limit"), 0.0);
        // Five trades over the minimum of three; newest violation first.
        assert_eq!(c.violations[0].key, "rush2");
        assert_eq!(metric(&c, "profit_factor").status, Status::Missed);
    }

    #[test]
    fn daily_limit_counts_opens_after_the_days_loss() {
        let s = spec(0, 1000, 100); // limit 3 × 100
        let trips = vec![
            (1, trip("l1", 1, 2, -150.0)),
            (1, trip("l2", 2, 3, -160.0)),
            (1, trip("after", 4, 5, 10.0)),
        ];
        let c = score(&s, &trips, None, 10 * H, 0);
        assert_eq!(metric(&c, "daily_limit").value, Some(1.0));
        assert_eq!(
            c.violations
                .iter()
                .filter(|v| v.rule == "daily_limit")
                .count(),
            1
        );
    }

    #[test]
    fn stop_cover_uses_the_grace_period_and_skips_unwatched_positions() {
        let trips = vec![
            (1, trip("ok", 11, 12, 10.0)),
            (1, trip("late", 13, 14, 10.0)),
            (1, trip("none", 15, 16, 10.0)),
            (1, trip("unwatched", 17, 18, 10.0)),
        ];
        let rec = |open: i64, seen: i64, full: Option<i64>| CoverRecord {
            account: 1,
            base: "BTC".into(),
            dir: Dir::Long,
            opened_ms: open,
            first_seen: seen,
            first_full_ms: full,
        };
        let cover = vec![
            // Live open time 30 s after the first fill: still the same trade.
            rec(11 * H + 30_000, 11 * H + 40_000, Some(11 * H + 60_000)),
            rec(13 * H, 13 * H + 5_000, Some(13 * H + 10 * 60_000)),
            rec(15 * H, 15 * H + 5_000, None),
            // Seen only an hour after it opened, never covered: not known.
            rec(17 * H, 18 * H, None),
        ];
        let c = score(&spec(10, 1000, 100), &trips, Some(&cover), 20 * H, 0);
        let m = metric(&c, "stop_cover");
        assert_eq!(m.sample, 3);
        assert_eq!(m.value, Some(1.0 / 3.0));
        assert_eq!(m.status, Status::Missed);
        assert_eq!(
            c.violations
                .iter()
                .filter(|v| v.rule == "stop_cover")
                .count(),
            2
        );
    }

    #[test]
    fn too_few_trades_give_no_profit_factor_verdict() {
        let trips = vec![(1, trip("a", 11, 12, 50.0)), (1, trip("b", 13, 14, -10.0))];
        let c = score(&spec(10, 20, 100), &trips, None, 30 * H, 0);
        assert_eq!(c.ended_by, Some("date"));
        assert_eq!(metric(&c, "profit_factor").status, Status::Insufficient);
        let v = c.verdict.unwrap();
        assert_eq!(v.outcome, Outcome::NoEdge);
        assert_eq!(v.missed, vec!["profit_factor"]);
    }

    #[test]
    fn taker_share_is_weighted_by_traded_value() {
        let mut a = trip("a", 11, 12, 10.0);
        a.facts.as_mut().unwrap().taker_share = 1.0;
        a.notional = 3000.0;
        let mut b = trip("b", 13, 14, 10.0);
        b.facts.as_mut().unwrap().taker_share = 0.0;
        let mut c0 = trip("c", 15, 16, 10.0);
        c0.facts = None;
        let c = score(
            &spec(10, 1000, 100),
            &[(1, a), (1, b), (1, c0)],
            None,
            20 * H,
            0,
        );
        let m = metric(&c, "taker_share");
        assert_eq!(m.value, Some(0.75));
        assert_eq!(m.status, Status::Missed);
        assert_eq!(c.no_fill_details, 1);
    }

    #[test]
    fn default_settings_are_valid_and_generic() {
        let s = TrialSettings::default();
        assert!(s.problems().is_empty());
        assert_eq!(s.equity_floor_usd, None);
        assert_eq!(s.daily_limit(), s.max_loss_usd * 3.0);
    }
}
