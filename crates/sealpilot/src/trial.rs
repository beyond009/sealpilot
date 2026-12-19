//! What the live monitor still does for the trial period until it is wired to `sealpilot.trial` (see
//! docs/rfc/notes/trial-wiring.md): stop timing, the period for the equity floor, broken-rule numbers and
//! the daily-report line. The trial's pages and routes are the plugin's; `/api/trial` is an alias to them.

use crate::{now_ms, ApiError, AppState};
use sealpilot_core::live::{Alert, LiveTrip};
use sealpilot_core::stats::{trip_row, TripRow};
#[cfg(test)]
use sealpilot_core::trial::TrialSettings;
use sealpilot_core::trial::{counted, score, CoverRecord, Scorecard, Status, StopCover, TrialSpec};
use sealpilot_core::Dir;

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct Row {
    id: i64,
    account_ids: String,
    start_ms: i64,
    end_ms: i64,
    target_trades: i64,
    settings: String,
}

impl Row {
    fn spec(&self) -> TrialSpec {
        TrialSpec {
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            target_trades: self.target_trades.max(1) as u32,
            accounts: serde_json::from_str(&self.account_ids).unwrap_or_default(),
            settings: serde_json::from_str(&self.settings).unwrap_or_default(),
        }
    }
}

const SELECT: &str =
    "SELECT id, account_ids, start_ms, end_ms, target_trades, settings FROM trial_periods";

async fn active(s: &AppState) -> Result<Option<Row>, sqlx::Error> {
    sqlx::query_as(&format!("{SELECT} WHERE status = 'active'"))
        .fetch_optional(&s.db)
        .await
}

/// When each position was first fully covered by stops (step 2 records these; empty until then).
async fn stop_cover(s: &AppState) -> Option<StopCover> {
    let rows: Vec<(i64, String, String, i64, i64, Option<i64>)> = sqlx::query_as(
        "SELECT account_id, base, dir, opened_ms, first_seen, first_full_ms FROM trip_stop_cover",
    )
    .fetch_all(&s.db)
    .await
    .ok()?;
    Some(
        rows.into_iter()
            .map(
                |(account, base, dir, opened_ms, first_seen, first_full_ms)| CoverRecord {
                    account,
                    base,
                    dir: if dir == "short" {
                        Dir::Short
                    } else {
                        Dir::Long
                    },
                    opened_ms,
                    first_seen,
                    first_full_ms,
                },
            )
            .collect(),
    )
}

/// Keep what the monitor saw of the closed positions' stops.
pub(crate) async fn record_cover(s: &AppState, closed: &[LiveTrip]) {
    for t in closed {
        let r = sqlx::query("INSERT OR IGNORE INTO trip_stop_cover (account_id, inst, base, dir, opened_ms, first_seen, first_full_ms, closed_ms, first_stop_px) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(t.account)
            .bind(&t.inst)
            .bind(&t.base)
            .bind(if t.dir == Dir::Short { "short" } else { "long" })
            .bind(t.opened_ms)
            .bind(t.first_seen)
            .bind(t.first_full_ms)
            .bind(t.closed_ms.unwrap_or_else(now_ms))
            .bind(t.first_stop)
            .execute(&s.db)
            .await;
        if let Err(e) = r {
            tracing::warn!("recording the stop timing of a closed position: {e}");
        }
    }
}

/// The running period's set-up, without scoring it.
pub(crate) async fn active_spec(s: &AppState) -> Option<TrialSpec> {
    active(s).await.ok().flatten().map(|r| r.spec())
}

/// Alert keys that are a broken trial rule: no stop in time, add to a loser, held too long, opened
/// after the day's loss limit, larger right after a win, loss over the limit.
const VIOLATION_KEYS: [&str; 6] = [
    "no_stop|",
    "add_loser|",
    "long_hold|",
    "after_stop|",
    "win_rush|",
    "loss_cap|",
];

/// The key's account and open time: `{rule}|{account}|{inst}|{dir}|{opened_ms}...`.
fn key_parts(key: &str) -> Option<(i64, i64)> {
    let p: Vec<&str> = key.split('|').collect();
    Some((p.get(1)?.parse().ok()?, p.get(4)?.parse().ok()?))
}

fn in_period(spec: &TrialSpec, key: &str) -> bool {
    VIOLATION_KEYS.iter().any(|p| key.starts_with(p))
        && key_parts(key).is_some_and(|(a, opened)| {
            (spec.accounts.is_empty() || spec.accounts.contains(&a))
                && opened >= spec.start_ms
                && opened <= spec.end_ms
        })
}

/// For an alert that breaks a trial rule: the how-many-th broken rule of the running period it is.
/// None for other alerts and for reminders of one already counted.
pub(crate) async fn nth_violation(s: &AppState, a: &Alert) -> Option<usize> {
    let spec = active_spec(s).await?;
    if !in_period(&spec, &a.key) {
        return None;
    }
    let keys: Vec<String> = sqlx::query_scalar("SELECT DISTINCT key FROM alerts WHERE ts >= ?")
        .bind(spec.start_ms)
        .fetch_all(&s.db)
        .await
        .ok()?;
    if keys.contains(&a.key) {
        return None;
    }
    Some(keys.iter().filter(|k| in_period(&spec, k)).count() + 1)
}

/// The alert text with the count added to its first line.
pub(crate) fn with_count(text: &str, n: usize, lang: &str) -> String {
    let tag = if lang == "zh" {
        format!("（本期第 {n} 次违规）")
    } else {
        format!(" (broken rule #{n} this period)")
    };
    match text.split_once('\n') {
        Some((first, rest)) => format!("{first}{tag}\n{rest}"),
        None => format!("{text}{tag}"),
    }
}

/// One line on the running period for the daily report.
pub(crate) async fn report_line(s: &AppState, lang: &str) -> Option<String> {
    let (row, c, _) = refresh(s).await.ok()??;
    let zh = lang == "zh";
    let broken: u32 = c.violations.iter().map(|v| v.count).sum();
    let days = ((row.end_ms - c.now).max(0) + 86_400_000 - 1) / 86_400_000;
    let mut parts = vec![if zh {
        format!("验证期：第 {}/{} 笔", c.trades, c.target_trades)
    } else {
        format!("Trial: trade {}/{}", c.trades, c.target_trades)
    }];
    parts.push(if zh {
        format!("违规 {broken} 次")
    } else {
        format!("{broken} broken rules")
    });
    if let Some(m) = c.metrics.iter().find(|m| m.id == "stop_cover") {
        if let Some(v) = m.value {
            let ok = (v * m.sample as f64).round() as usize;
            parts.push(if zh {
                format!("止损按时 {ok}/{}", m.sample)
            } else {
                format!("stops in time {ok}/{}", m.sample)
            });
        }
    }
    if let Some(m) = c.metrics.iter().find(|m| m.id == "profit_factor") {
        let v = m.value.map_or("—".to_string(), |v| format!("{v:.2}"));
        let few = m.status == Status::Insufficient;
        parts.push(match (zh, few) {
            (true, true) => format!("盈利因子 {v}（样本不足）"),
            (true, false) => format!("盈利因子 {v}"),
            (false, true) => format!("profit factor {v} (too few trades)"),
            (false, false) => format!("profit factor {v}"),
        });
    }
    parts.push(if zh {
        format!("还剩 {days} 天")
    } else {
        format!("{days} days left")
    });
    let tz = sealpilot_core::settings::utc_label(c.thresholds.tz_offset_min);
    parts.push(if zh {
        format!("单日按 {tz} 计")
    } else {
        format!("days cut at {tz} midnight")
    });
    Some(parts.join(" · "))
}

/// The scorecard of a period now, and the counted trades as trade rows (for the trade chart).
pub async fn card(
    s: &AppState,
    row: &Row,
    now: i64,
) -> Result<(Scorecard, Vec<TripRow>), ApiError> {
    let rules = crate::api::load_rules(s).await?;
    let trips = crate::sync::load_all_trips(s)
        .await
        .map_err(|_| ApiError::internal())?;
    let spec = row.spec();
    let cover = stop_cover(s).await;
    let bench = crate::bench::load(s).await;
    let mut c = score(&spec, &trips, cover.as_ref(), &bench, now, &rules);
    c.thresholds.changed_at = crate::api::thresholds_changed_at(s).await;
    let rows = counted(&spec, &trips)
        .into_iter()
        .map(|(a, t)| {
            let rules: Vec<&'static str> = c
                .violations
                .iter()
                .filter(|v| v.account == *a && v.key == t.key)
                .map(|v| v.rule)
                .collect();
            trip_row(*a, t, rules)
        })
        .collect();
    Ok((c, rows))
}

/// Close the period, keeping its final scorecard.
async fn close(s: &AppState, row: &Row, c: &Scorecard, now: i64) -> Result<(), ApiError> {
    sqlx::query("UPDATE trial_periods SET status = 'ended', ended_at = ?, final_card = ? WHERE id = ? AND status = 'active'")
        .bind(now)
        .bind(serde_json::to_string(c).map_err(|_| ApiError::internal())?)
        .bind(row.id)
        .execute(&s.db)
        .await?;
    Ok(())
}

/// Close the running period if its date or trade count is reached. Returns it scored.
pub async fn refresh(s: &AppState) -> Result<Option<(Row, Scorecard, Vec<TripRow>)>, ApiError> {
    let Some(row) = active(s).await? else {
        return Ok(None);
    };
    let now = now_ms();
    let (c, rows) = card(s, &row, now).await?;
    if c.finished {
        close(s, &row, &c, now).await?;
        return Ok(None);
    }
    Ok(Some((row, c, rows)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(accounts: Vec<i64>) -> TrialSpec {
        TrialSpec {
            start_ms: 1_000,
            end_ms: 9_000,
            target_trades: 100,
            accounts,
            settings: TrialSettings::default(),
        }
    }

    #[test]
    fn violation_keys_count_only_positions_opened_in_the_period() {
        let all = spec(vec![]);
        assert!(in_period(
            &all,
            "add_loser|1|BTC-USDT-SWAP|long|2000|0.010000"
        ));
        assert!(in_period(&all, "after_stop|1|ETH-USDT-SWAP|short|2000"));
        // Opened before the start, or a rule the trial does not judge.
        assert!(!in_period(&all, "long_hold|1|BTC-USDT-SWAP|long|500"));
        assert!(!in_period(&all, "risk_cap|1|BTC-USDT-SWAP|long|2000|3"));
        assert!(!in_period(&all, "daily_stop|1000"));
        // Another account.
        assert!(!in_period(
            &spec(vec![2]),
            "no_stop|1|BTC-USDT-SWAP|long|2000"
        ));
        assert!(in_period(
            &spec(vec![1]),
            "no_stop|1|BTC-USDT-SWAP|long|2000"
        ));
    }

    #[test]
    fn the_count_goes_on_the_first_line() {
        assert_eq!(with_count("a\nb", 3, "zh"), "a（本期第 3 次违规）\nb");
        assert_eq!(with_count("a", 1, "en"), "a (broken rule #1 this period)");
    }
}
