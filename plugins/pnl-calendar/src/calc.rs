//! Pure daily PnL calendar calculations.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use sealpilot_core::history::{local_day, tag_rules};
use sealpilot_core::stats::{trip_row, TripRow};
use sealpilot_core::{RuleSettings, Trip};
use serde::Serialize;

/// Civil `(year, month, day)` for a UTC timestamp shifted by `offset_min` minutes east of UTC.
/// Uses Howard Hinnant's proleptic Gregorian algorithm (matches `sealpilot_core::stats::year_month`).
pub fn local_ymd(ms: i64, offset_min: i32) -> (i64, u32, u32) {
    let z = local_day(ms, offset_min) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn format_ymd(y: i64, m: u32, d: u32) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(y) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Validates a strict `YYYY-MM-DD` calendar date string.
pub fn is_valid_ymd(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let y_ok = bytes[0..4].iter().all(|b| b.is_ascii_digit());
    let m_ok = bytes[5..7].iter().all(|b| b.is_ascii_digit());
    let d_ok = bytes[8..10].iter().all(|b| b.is_ascii_digit());
    if !(y_ok && m_ok && d_ok) {
        return false;
    }
    let Ok(y) = s[0..4].parse::<i64>() else {
        return false;
    };
    let Ok(m) = s[5..7].parse::<u32>() else {
        return false;
    };
    let Ok(d) = s[8..10].parse::<u32>() else {
        return false;
    };
    y >= 1 && (1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m)
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DayCell {
    pub date: String,
    pub n: usize,
    pub wins: usize,
    pub losses: usize,
    pub net: f64,
    pub gross: f64,
    pub fee: f64,
    pub funding: f64,
    pub broken: usize,
}

impl DayCell {
    pub fn empty(date: String) -> Self {
        Self {
            date,
            n: 0,
            wins: 0,
            losses: 0,
            net: 0.0,
            gross: 0.0,
            fee: 0.0,
            funding: 0.0,
            broken: 0,
        }
    }

    fn add(&mut self, t: &Trip, has_broken_rule: bool) {
        self.n += 1;
        if t.net > 0.0 {
            self.wins += 1;
        } else {
            self.losses += 1;
        }
        self.net += t.net;
        self.gross += t.gross;
        self.fee += t.fee;
        self.funding += t.funding;
        if has_broken_rule {
            self.broken += 1;
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CalendarSummary {
    pub tz: i32,
    pub min_date: Option<String>,
    pub max_date: Option<String>,
    pub years: Vec<i64>,
    pub days: Vec<DayCell>,
}

#[derive(Debug, Serialize)]
pub struct DayDetail {
    pub date: String,
    pub summary: DayCell,
    pub trades: Vec<TripRow>,
}

/// Aggregates closed trips into daily cells in the caller's timezone.
/// Rule tags are computed across all given trips so cross-trade rules stay accurate.
pub fn build_calendar(
    trips: &[(i64, &Trip)],
    rules: &RuleSettings,
    offset_min: i32,
) -> CalendarSummary {
    let refs: Vec<&Trip> = trips.iter().map(|(_, t)| *t).collect();
    let tags = tag_rules(&refs, rules, offset_min);

    let mut by_day: BTreeMap<String, DayCell> = BTreeMap::new();
    let mut year_set: BTreeSet<i64> = BTreeSet::new();
    for (t, tg) in refs.iter().zip(tags.iter()) {
        let (y, m, d) = local_ymd(t.closed_ms, offset_min);
        let date = format_ymd(y, m, d);
        year_set.insert(y);
        by_day
            .entry(date.clone())
            .or_insert_with(|| DayCell::empty(date))
            .add(t, !tg.is_empty());
    }

    let min_date = by_day.keys().next().cloned();
    let max_date = by_day.keys().next_back().cloned();
    CalendarSummary {
        tz: offset_min,
        min_date,
        max_date,
        years: year_set.into_iter().collect(),
        days: by_day.into_values().collect(),
    }
}

/// Returns all trades closing on `date` (in `offset_min`), sorted newest close first, plus the day summary.
pub fn build_day_detail(
    trips: &[(i64, &Trip)],
    rules: &RuleSettings,
    offset_min: i32,
    date: &str,
) -> DayDetail {
    let refs: Vec<&Trip> = trips.iter().map(|(_, t)| *t).collect();
    let tags = tag_rules(&refs, rules, offset_min);

    let mut summary = DayCell::empty(date.to_string());
    let mut trades = Vec::new();
    for ((account_id, t), tg) in trips.iter().zip(tags) {
        let (y, m, d) = local_ymd(t.closed_ms, offset_min);
        if format_ymd(y, m, d) == date {
            summary.add(t, !tg.is_empty());
            trades.push(trip_row(*account_id, t, tg));
        }
    }
    trades.sort_by_key(|r| Reverse(r.closed_ms));
    DayDetail {
        date: date.to_string(),
        summary,
        trades,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use sealpilot_core::Dir;

    fn ts(y: i32, m: u32, d: u32, hh: u32, mm: u32) -> i64 {
        Utc.with_ymd_and_hms(y, m, d, hh, mm, 0)
            .single()
            .unwrap()
            .timestamp_millis()
    }

    fn mk_trip(key: &str, opened_ms: i64, closed_ms: i64, net: f64) -> Trip {
        Trip {
            key: key.into(),
            inst: "BTC-USDT-SWAP".into(),
            base: "BTC".into(),
            dir: Dir::Long,
            opened_ms,
            closed_ms,
            entry_px: 100.0,
            exit_px: 101.0,
            max_qty: 1.0,
            notional: 100.0,
            gross: net + 1.0,
            fee: -0.8,
            funding: -0.2,
            net,
            liquidated: false,
            carried: false,
            leverage: Some(5.0),
            facts: None,
        }
    }

    #[test]
    fn local_ymd_respects_timezone_leap_day_and_year_boundary() {
        // 2024-02-28 20:00 UTC -> 2024-02-29 04:00 UTC+8 (leap day)
        let leap = ts(2024, 2, 28, 20, 0);
        assert_eq!(local_ymd(leap, 0), (2024, 2, 28));
        assert_eq!(local_ymd(leap, 480), (2024, 2, 29));

        // 2025-12-31 18:00 UTC -> 2026-01-01 02:00 UTC+8, still 2025-12-31 at UTC-5
        let nye = ts(2025, 12, 31, 18, 0);
        assert_eq!(local_ymd(nye, 0), (2025, 12, 31));
        assert_eq!(local_ymd(nye, 480), (2026, 1, 1));
        assert_eq!(local_ymd(nye, -300), (2025, 12, 31));

        // 2026-01-01 02:00 UTC -> 2025-12-31 21:00 UTC-5
        let nyd = ts(2026, 1, 1, 2, 0);
        assert_eq!(local_ymd(nyd, -300), (2025, 12, 31));
    }

    #[test]
    fn validates_strict_ymd() {
        assert!(is_valid_ymd("2024-02-29"));
        assert!(!is_valid_ymd("2025-02-29"));
        assert!(is_valid_ymd("2026-12-31"));
        assert!(!is_valid_ymd("2026-13-01"));
        assert!(!is_valid_ymd("2026-00-10"));
        assert!(!is_valid_ymd("2026-04-31"));
        assert!(!is_valid_ymd("2026-1-1"));
        assert!(!is_valid_ymd("bad"));
    }

    #[test]
    fn build_calendar_groups_and_tags_broken_rules() {
        let rules = RuleSettings {
            max_loss_usd: 50.0,
            ..Default::default()
        };
        let t1 = mk_trip("1", ts(2026, 5, 1, 1, 0), ts(2026, 5, 1, 2, 0), 30.0);
        let t2 = mk_trip("2", ts(2026, 5, 1, 3, 0), ts(2026, 5, 1, 4, 0), -80.0);
        let t3 = mk_trip("3", ts(2026, 5, 1, 18, 0), ts(2026, 5, 1, 19, 0), 15.0);
        let pairs = [(1, &t1), (1, &t2), (2, &t3)];

        let cal_utc = build_calendar(&pairs, &rules, 0);
        assert_eq!(cal_utc.days.len(), 1);
        assert_eq!(cal_utc.days[0].date, "2026-05-01");
        assert_eq!(cal_utc.days[0].n, 3);
        assert_eq!(cal_utc.days[0].wins, 2);
        assert_eq!(cal_utc.days[0].losses, 1);
        assert_eq!(cal_utc.days[0].broken, 1);
        assert!((cal_utc.days[0].net - (-35.0)).abs() < 1e-9);
        assert_eq!(cal_utc.years, vec![2026]);

        // In UTC+8, t3 closed at 2026-05-02 03:00.
        let cal_east = build_calendar(&pairs, &rules, 480);
        assert_eq!(cal_east.days.len(), 2);
        assert_eq!(cal_east.min_date.as_deref(), Some("2026-05-01"));
        assert_eq!(cal_east.max_date.as_deref(), Some("2026-05-02"));
        assert_eq!(cal_east.days[0].n, 2);
        assert_eq!(cal_east.days[1].n, 1);
    }

    #[test]
    fn build_day_detail_filters_and_sorts_newest_first() {
        let rules = RuleSettings {
            max_loss_usd: 50.0,
            ..Default::default()
        };
        let t1 = mk_trip("early", ts(2026, 5, 1, 1, 0), ts(2026, 5, 1, 2, 0), 20.0);
        let t2 = mk_trip("late", ts(2026, 5, 1, 3, 0), ts(2026, 5, 1, 4, 0), -70.0);
        let t3 = mk_trip("next", ts(2026, 5, 2, 1, 0), ts(2026, 5, 2, 2, 0), 10.0);
        let pairs = [(1, &t1), (2, &t2), (1, &t3)];

        let d = build_day_detail(&pairs, &rules, 0, "2026-05-01");
        assert_eq!(d.summary.n, 2);
        assert_eq!(d.summary.broken, 1);
        assert_eq!(d.trades.len(), 2);
        assert_eq!(d.trades[0].key, "late");
        assert_eq!(d.trades[0].account_id, 2);
        assert!(d.trades[0].rules.contains(&"loss_cap"));
        assert_eq!(d.trades[1].key, "early");
        assert!(d.trades[1].rules.is_empty());

        let empty = build_day_detail(&pairs, &rules, 0, "2026-05-10");
        assert_eq!(empty.summary.n, 0);
        assert!(empty.trades.is_empty());
    }
}
