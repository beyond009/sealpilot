//! The replay test of a custom rule: the rule on the accounts as they are now (nothing is sent), then over the
//! past trades, at each open and close and every hour while something was open. Pure: the caller loads the
//! trades, the accounts and the live parts.

use crate::jsctx::{due, Ctx, CtxAccount, CtxOrder, CtxPosition, CtxStop, CtxTrade};
use crate::sandbox::Engine;
use sealpilot_rules::{day_start, RuleSettings};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

fn day_pnl_of(trades: &[CtxTrade], since: i64, until: i64) -> (f64, BTreeMap<String, f64>) {
    let mut by = BTreeMap::new();
    let mut total = 0.0;
    for t in trades
        .iter()
        .filter(|t| t.closed_at >= since && t.closed_at <= until)
    {
        total += t.net;
        *by.entry(t.account.to_string()).or_insert(0.0) += t.net;
    }
    (total, by)
}

#[derive(Debug, Clone, Serialize)]
pub struct ReplayAlert {
    pub ts: i64,
    pub text: String,
    pub key: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct TestResult {
    pub name: String,
    pub description: String,
    /// The rule on the accounts as they are now (nothing is sent).
    pub now: Vec<ReplayAlert>,
    pub now_logs: Vec<String>,
    pub now_error: Option<String>,
    /// The rule over past trades.
    pub days: i64,
    pub runs: usize,
    pub trades: usize,
    pub total_alerts: usize,
    pub alerts: Vec<ReplayAlert>,
    pub logs: Vec<String>,
    pub error: Option<ReplayError>,
    pub stopped_early: bool,
    pub ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReplayError {
    pub ts: i64,
    pub message: String,
}

const REPLAY_RUNS: usize = 8000;
const REPLAY_MS: u128 = 30_000;
const REPLAY_SHOWN: usize = 500;

/// Times to run the rule at: each open and close, and every hour while something is open.
pub fn replay_points(trades: &[CtxTrade], from: i64, to: i64) -> Vec<i64> {
    let mut pts = Vec::new();
    for t in trades {
        if t.opened_at >= from && t.opened_at <= to {
            pts.push(t.opened_at);
        }
        if t.closed_at >= from && t.closed_at <= to {
            pts.push(t.closed_at);
        }
        let mut h = (t.opened_at.max(from) / HOUR + 1) * HOUR;
        while h < t.closed_at.min(to) {
            pts.push(h);
            h += HOUR;
        }
    }
    pts.sort_unstable();
    pts.dedup();
    if pts.len() > REPLAY_RUNS {
        pts.drain(..pts.len() - REPLAY_RUNS);
    }
    pts
}

/// Positions open at `t` (opened at or before, closed after), as far as the history knows them.
pub fn replay_positions(trades: &[CtxTrade], t: i64) -> Vec<CtxPosition> {
    trades
        .iter()
        .filter(|x| x.opened_at <= t && x.closed_at > t)
        .map(|x| CtxPosition {
            account: x.account,
            account_label: x.account_label.clone(),
            symbol: x.symbol.clone(),
            base: x.base.clone(),
            side: x.side,
            qty: x.max_qty,
            entry: x.entry,
            mark: None,
            upl: None,
            notional: x.notional,
            leverage: x.leverage,
            liq_price: None,
            opened_at: x.opened_at,
            max_qty: x.max_qty,
            max_notional: x.notional,
            stop_covered: None,
            stop_loss: None,
        })
        .collect()
}

/// Positions, stops, orders and realized result per account, as the monitor last saw them.
pub type LiveParts = (
    Vec<CtxPosition>,
    Vec<CtxStop>,
    Vec<CtxOrder>,
    BTreeMap<i64, f64>,
);

#[allow(clippy::too_many_arguments)]
pub fn test_blocking(
    source: &str,
    days: i64,
    now: i64,
    rules: &RuleSettings,
    accounts: &[CtxAccount],
    trades: &[CtxTrade],
    live: Option<LiveParts>,
) -> Result<TestResult, String> {
    let started = std::time::Instant::now();
    let e = Engine::load(source)?;
    let mut r = TestResult {
        name: e.meta.name.clone(),
        description: e.meta.description.clone(),
        days,
        ..Default::default()
    };
    e.set_trades(&serde_json::to_string(trades).map_err(|e| e.to_string())?)?;
    let closed_by = |t: i64| trades.partition_point(|x| x.closed_at <= t);
    // Now, on the live accounts (or with no positions if the monitor has not run yet).
    let (positions, stops, orders, day_pnl) = live.unwrap_or_default();
    let ctx = Ctx {
        now,
        replay: false,
        day_start: day_start(now, rules.tz_offset_min),
        tz_offset_min: rules.tz_offset_min,
        lang: &rules.alert_lang,
        accounts,
        positions,
        stops,
        orders,
        day_pnl: day_pnl.values().sum(),
        day_pnl_by_account: day_pnl.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        settings: rules,
    };
    match e.run(
        &serde_json::to_string(&ctx).unwrap_or_default(),
        &json!({}),
        closed_by(now),
    ) {
        Ok(out) => {
            r.now = out
                .alerts
                .into_iter()
                .map(|a| ReplayAlert {
                    ts: now,
                    text: a.text,
                    key: a.key,
                })
                .collect();
            r.now_logs = out.logs;
        }
        Err(err) => r.now_error = Some(err),
    }
    // The history.
    let from = now - days * DAY;
    r.trades = trades.iter().filter(|t| t.closed_at >= from).count();
    let mut state = json!({});
    let mut sent = BTreeMap::new();
    for t in replay_points(trades, from, now) {
        if started.elapsed().as_millis() > REPLAY_MS {
            r.stopped_early = true;
            break;
        }
        let day = day_start(t, rules.tz_offset_min);
        let n = closed_by(t);
        let (day_pnl, by) = day_pnl_of(&trades[..n], day, t);
        let ctx = Ctx {
            now: t,
            replay: true,
            day_start: day,
            tz_offset_min: rules.tz_offset_min,
            lang: &rules.alert_lang,
            accounts,
            positions: replay_positions(trades, t),
            stops: Vec::new(),
            orders: Vec::new(),
            day_pnl,
            day_pnl_by_account: by,
            settings: rules,
        };
        r.runs += 1;
        match e.run(&serde_json::to_string(&ctx).unwrap_or_default(), &state, n) {
            Ok(out) => {
                state = out.state;
                for l in out.logs {
                    if r.logs.len() < 50 {
                        r.logs.push(l);
                    }
                }
                for a in out.alerts {
                    if due(&mut sent, &a.key, &a, t) {
                        r.total_alerts += 1;
                        if r.alerts.len() < REPLAY_SHOWN {
                            r.alerts.push(ReplayAlert {
                                ts: t,
                                text: a.text,
                                key: a.key,
                            });
                        }
                    }
                }
            }
            Err(message) => {
                r.error = Some(ReplayError { ts: t, message });
                break;
            }
        }
    }
    r.ms = started.elapsed().as_millis() as u64;
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::RuleAlert;

    fn trade(a: i64, open: i64, close: i64, net: f64) -> CtxTrade {
        CtxTrade {
            account: a,
            account_label: "A".into(),
            symbol: "BTCUSDT".into(),
            base: "BTC".into(),
            side: "long",
            opened_at: open,
            closed_at: close,
            entry: 100.0,
            exit: 101.0,
            max_qty: 1.0,
            notional: 100.0,
            gross: net,
            fees: 0.0,
            funding: 0.0,
            net,
            liquidated: false,
            leverage: None,
            adds: None,
            adds_to_loser: None,
        }
    }

    #[test]
    fn replay_points_cover_opens_closes_and_hours() {
        let t = [trade(1, 30 * 60_000, 3 * HOUR + 5, 1.0)];
        assert_eq!(
            replay_points(&t, 0, 10 * HOUR),
            vec![30 * 60_000, HOUR, 2 * HOUR, 3 * HOUR, 3 * HOUR + 5]
        );
        assert_eq!(replay_positions(&t, HOUR).len(), 1);
        assert!(replay_positions(&t, 3 * HOUR + 5).is_empty());
    }

    #[test]
    fn replay_runs_the_rule_over_history() {
        let accounts = vec![CtxAccount {
            id: 1,
            label: "A".into(),
            exchange: "okx".into(),
        }];
        let trades = vec![
            trade(1, 0, HOUR, -10.0),
            trade(1, 2 * HOUR, 3 * HOUR, -20.0),
            trade(1, 4 * HOUR, 5 * HOUR, 5.0),
            trade(1, 5 * HOUR + 1, 6 * HOUR, 1.0),
        ];
        let src = r#"export default { name: "Two losses", check(ctx) {
            const last = ctx.trades.slice(-2);
            if (last.length === 2 && last.every(t => t.net < 0))
              for (const p of ctx.positions) ctx.alert(`after two losses: ${p.symbol}`, { key: String(p.openedAt) });
        } }"#;
        let rules = RuleSettings::default();
        let r = test_blocking(src, 1, 7 * HOUR, &rules, &accounts, &trades, None).unwrap();
        assert_eq!(r.name, "Two losses");
        assert!(r.error.is_none(), "{:?}", r.error);
        // Only the third trade opens right after two losses; it alerts once, not every hour.
        assert_eq!(r.total_alerts, 1);
        assert_eq!(r.alerts[0].ts, 4 * HOUR);
        assert!(r.now.is_empty());
    }

    #[test]
    fn replay_reports_the_first_error() {
        let accounts = vec![];
        let trades = vec![trade(1, 0, HOUR, -10.0)];
        let src = "export default { name: 'x', check(ctx) { if (ctx.replay) ctx.positions[0].mark.toFixed(2) } }";
        let r = test_blocking(
            src,
            1,
            2 * HOUR,
            &RuleSettings::default(),
            &accounts,
            &trades,
            None,
        )
        .unwrap();
        let e = r.error.unwrap();
        assert_eq!(e.ts, 0);
        assert!(e.message.contains("null"), "{}", e.message);
    }

    #[test]
    fn reminders_follow_remind_minutes() {
        let a = RuleAlert {
            text: "t".into(),
            key: "k".into(),
            remind_min: Some(60.0),
        };
        let mut sent = BTreeMap::new();
        assert!(due(&mut sent, "k", &a, 0));
        assert!(!due(&mut sent, "k", &a, 30 * 60_000));
        assert!(due(&mut sent, "k", &a, HOUR));
        let once = RuleAlert {
            remind_min: None,
            ..a
        };
        assert!(!due(&mut sent, "k", &once, 100 * HOUR));
    }
}
