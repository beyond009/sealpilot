//! The trial's pure parts: which alerts are broken trial rules and their number, the daily-report line, the
//! equity-floor decision and the stop-timing records. The scorecard itself is
//! [`sealpilot_core::trial::score`]. No I/O here.

use sealpilot_core::trial::{Scorecard, Status, TrialSettings, TrialSpec};
use sealpilot_kernel::events::{Dir, LiveTrip};
use serde_json::Value;

pub const DAY: i64 = 86_400_000;

/// A `trial_periods` row.
#[derive(Debug, Clone, PartialEq)]
pub struct Period {
    pub id: i64,
    pub account_ids: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub target_trades: i64,
    pub settings: String,
    pub status: String,
    pub created_at: i64,
    pub ended_at: Option<i64>,
    pub final_card: Option<String>,
}

impl Period {
    /// From a row as JSON (the plugin database's answer).
    pub fn from_row(r: &serde_json::Map<String, Value>) -> Period {
        let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let i = |k: &str| r.get(k).and_then(Value::as_i64).unwrap_or(0);
        Period {
            id: i("id"),
            account_ids: s("account_ids"),
            start_ms: i("start_ms"),
            end_ms: i("end_ms"),
            target_trades: i("target_trades"),
            settings: s("settings"),
            status: s("status"),
            created_at: i("created_at"),
            ended_at: r.get("ended_at").and_then(Value::as_i64),
            final_card: r
                .get("final_card")
                .and_then(Value::as_str)
                .map(str::to_string),
        }
    }

    pub fn spec(&self) -> TrialSpec {
        TrialSpec {
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            target_trades: self.target_trades.max(1) as u32,
            accounts: serde_json::from_str(&self.account_ids).unwrap_or_default(),
            settings: serde_json::from_str::<TrialSettings>(&self.settings).unwrap_or_default(),
        }
    }

    /// The period as the page reads it.
    pub fn view(&self) -> Value {
        let s = self.spec();
        serde_json::json!({
            "id": self.id,
            "accounts": s.accounts,
            "start_ms": self.start_ms,
            "end_ms": self.end_ms,
            "target_trades": s.target_trades,
            "settings": s.settings,
            "status": self.status,
            "created_at": self.created_at,
            "ended_at": self.ended_at,
        })
    }
}

/// Problems with a period's set-up (field names), empty when it is fine.
pub fn problems(start: i64, end: i64, target: u32, settings: &TrialSettings) -> Vec<String> {
    let mut p: Vec<String> = settings.problems().into_iter().map(String::from).collect();
    if end <= start {
        p.push("end_ms".into());
    }
    if target == 0 || target > 100_000 {
        p.push("target_trades".into());
    }
    p
}

/// Alert keys that are a broken trial rule: no stop in time, add to a loser, held too long, opened after the
/// day's loss limit, larger right after a win, loss over the limit.
pub const VIOLATION_KEYS: [&str; 6] = [
    "no_stop|",
    "add_loser|",
    "long_hold|",
    "after_stop|",
    "win_rush|",
    "loss_cap|",
];

/// The key's account and open time: `{rule}|{account}|{inst}|{dir}|{opened_ms}...`.
pub fn key_parts(key: &str) -> Option<(i64, i64)> {
    let p: Vec<&str> = key.split('|').collect();
    Some((p.get(1)?.parse().ok()?, p.get(4)?.parse().ok()?))
}

/// Is this alert key a broken trial rule on a position opened inside the period?
pub fn in_period(spec: &TrialSpec, key: &str) -> bool {
    VIOLATION_KEYS.iter().any(|p| key.starts_with(p))
        && key_parts(key).is_some_and(|(a, opened)| {
            (spec.accounts.is_empty() || spec.accounts.contains(&a))
                && opened >= spec.start_ms
                && opened <= spec.end_ms
        })
}

/// A broken rule as recorded: its alert key, when it was first seen, and its insertion order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub key: String,
    pub first_ts: i64,
    pub id: i64,
}

/// For an alert at `ts` with `key`: the how-many-th broken rule of the period it is. `None` for other alerts and
/// for reminders of one already counted (first seen before `ts`).
pub fn nth(spec: &TrialSpec, seen: &[Seen], key: &str, ts: i64) -> Option<usize> {
    if !in_period(spec, key) {
        return None;
    }
    let me = seen.iter().find(|s| s.key == key);
    if me.is_some_and(|m| m.first_ts < ts) {
        return None;
    }
    let (my_ts, my_id) = me.map_or((ts, i64::MAX), |m| (m.first_ts, m.id));
    let before = seen
        .iter()
        .filter(|s| s.key != key && in_period(spec, &s.key))
        .filter(|s| (s.first_ts, s.id) < (my_ts, my_id))
        .count();
    Some(before + 1)
}

/// The alert text with the count added to its first line.
pub fn with_count(text: &str, n: usize, lang: &str) -> String {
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
pub fn report_line(end_ms: i64, c: &Scorecard, lang: &str) -> String {
    let zh = lang == "zh";
    let broken: u32 = c.violations.iter().map(|v| v.count).sum();
    let days = ((end_ms - c.now).max(0) + DAY - 1) / DAY;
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
    parts.join(" · ")
}

/// What to do about one account's equity against the floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Floor {
    /// Above the floor: forget any earlier alert.
    Clear,
    /// At or below, and no alert within the reminder interval: alert now.
    Alert,
    /// At or below, alerted recently.
    Quiet,
}

/// The equity-floor rule: alert when equity is at or below the floor, again every `remind_ms` while it stays.
pub fn floor(equity: f64, floor: f64, last_alert: Option<i64>, now: i64, remind_ms: i64) -> Floor {
    if equity > floor {
        Floor::Clear
    } else if last_alert.is_some_and(|t| now - t < remind_ms) {
        Floor::Quiet
    } else {
        Floor::Alert
    }
}

/// Equity is read at most this often.
pub const FLOOR_EVERY_MS: i64 = 60_000;

/// A row of `trip_stop_cover` for a position that went flat: what the monitor saw of its stops.
#[derive(Debug, Clone, PartialEq)]
pub struct Cover {
    pub account: i64,
    pub inst: String,
    pub base: String,
    pub dir: &'static str,
    pub opened_ms: i64,
    pub first_seen: i64,
    pub first_full_ms: Option<i64>,
    pub closed_ms: i64,
    pub first_stop_px: Option<f64>,
}

/// The stop-timing records of the positions a live pass saw close.
pub fn covers(closed: &[LiveTrip], now: i64) -> Vec<Cover> {
    closed
        .iter()
        .map(|t| Cover {
            account: t.account,
            inst: t.inst.clone(),
            base: t.base.clone(),
            dir: if t.dir == Dir::Short { "short" } else { "long" },
            opened_ms: t.opened_ms,
            first_seen: t.first_seen,
            first_full_ms: t.first_full_ms,
            closed_ms: t.closed_ms.unwrap_or(now),
            first_stop_px: t.first_stop,
        })
        .collect()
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
        assert!(!in_period(&all, "long_hold|1|BTC-USDT-SWAP|long|500"));
        assert!(!in_period(&all, "risk_cap|1|BTC-USDT-SWAP|long|2000|3"));
        assert!(!in_period(&all, "daily_stop|1000"));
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

    #[test]
    fn broken_rules_are_numbered_once_in_order() {
        let s = spec(vec![]);
        let k1 = "no_stop|1|BTC-USDT-SWAP|long|2000";
        let k2 = "loss_cap|1|ETH-USDT-SWAP|long|3000";
        let seen = vec![
            Seen {
                key: k1.into(),
                first_ts: 2_100,
                id: 1,
            },
            Seen {
                key: "risk_cap|1|X|long|2000|3".into(),
                first_ts: 2_200,
                id: 2,
            },
        ];
        // The first one, as recorded or not yet recorded.
        assert_eq!(nth(&s, &seen, k1, 2_100), Some(1));
        assert_eq!(nth(&s, &[], k1, 2_100), Some(1));
        // A reminder of it later is not counted again.
        assert_eq!(nth(&s, &seen, k1, 5_000), None);
        // A new one is second, whether its listener ran before the waterfall or not.
        assert_eq!(nth(&s, &seen, k2, 3_000), Some(2));
        let mut both = seen.clone();
        both.push(Seen {
            key: k2.into(),
            first_ts: 3_000,
            id: 3,
        });
        assert_eq!(nth(&s, &both, k2, 3_000), Some(2));
        // Not a trial rule.
        assert_eq!(nth(&s, &both, "risk_cap|1|X|long|2000|3", 2_200), None);
    }

    #[test]
    fn the_floor_alerts_then_reminds() {
        assert_eq!(floor(1000.0, 900.0, Some(1), 10, 5), Floor::Clear);
        assert_eq!(floor(900.0, 900.0, None, 10, 5), Floor::Alert);
        assert_eq!(floor(800.0, 900.0, Some(8), 10, 5), Floor::Quiet);
        assert_eq!(floor(800.0, 900.0, Some(4), 10, 5), Floor::Alert);
    }

    #[test]
    fn setups_are_checked() {
        let s = TrialSettings::default();
        assert!(problems(0, 10, 5, &s).is_empty());
        assert_eq!(problems(10, 10, 0, &s), vec!["end_ms", "target_trades"]);
    }
}
