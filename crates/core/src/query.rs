//! Filters and groupings over closed trades, for questions about one's own history.

use crate::history::{dir_name, local_day};
use crate::stats::{summary, Group, HOLD_BUCKETS};
use crate::{Dir, Trip};
use serde::Deserialize;

/// Every field is optional; all given fields must match. Dates are local `YYYY-MM-DD`, `to` inclusive.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TradeFilter {
    pub from: Option<String>,
    pub to: Option<String>,
    /// Base asset or instrument, e.g. `BTC` or `BTC-USDT-SWAP` (case ignored).
    pub inst: Option<String>,
    /// `long` or `short`.
    pub dir: Option<String>,
    pub account_id: Option<i64>,
    /// `win` (net > 0) or `loss`.
    pub outcome: Option<String>,
    /// A rule tag, `any` (broke at least one rule) or `none`.
    pub rule: Option<String>,
    pub min_hold_hours: Option<f64>,
    pub max_hold_hours: Option<f64>,
    pub min_net: Option<f64>,
    pub max_net: Option<f64>,
    pub liquidated: Option<bool>,
}

/// Local midnight of `YYYY-MM-DD` in ms (UTC).
pub fn parse_date(s: &str, offset_min: i32) -> Option<i64> {
    let mut it = s.trim().splitn(3, '-');
    let y: i64 = it.next()?.parse().ok()?;
    let m: i64 = it.next()?.parse().ok()?;
    let d: i64 = it.next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(days_from_civil(y, m, d) * 86_400_000 - offset_min as i64 * 60_000)
}

/// Days since 1970-01-01 (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `YYYY-MM-DD` of a local day number.
pub fn day_string(day: i64) -> String {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}

/// Local `YYYY-MM-DD HH:MM` of a timestamp.
pub fn local_time(ms: i64, offset_min: i32) -> String {
    let local = ms + offset_min as i64 * 60_000;
    let min = local.div_euclid(60_000).rem_euclid(1440);
    format!(
        "{} {:02}:{:02}",
        day_string(local_day(ms, offset_min)),
        min / 60,
        min % 60
    )
}

impl TradeFilter {
    /// Problems with the filter itself, so a wrong date is reported instead of matching nothing.
    pub fn check(&self) -> Result<(), String> {
        for d in [&self.from, &self.to].into_iter().flatten() {
            if parse_date(d, 0).is_none() {
                return Err(format!("bad date {d:?}: use YYYY-MM-DD"));
            }
        }
        if let Some(d) = &self.dir {
            if !matches!(d.as_str(), "long" | "short") {
                return Err("dir must be long or short".into());
            }
        }
        if let Some(o) = &self.outcome {
            if !matches!(o.as_str(), "win" | "loss") {
                return Err("outcome must be win or loss".into());
            }
        }
        Ok(())
    }

    pub fn matches(&self, account: i64, t: &Trip, tags: &[&str], offset_min: i32) -> bool {
        if let Some(f) = self.from.as_deref().and_then(|d| parse_date(d, offset_min)) {
            if t.closed_ms < f {
                return false;
            }
        }
        if let Some(to) = self.to.as_deref().and_then(|d| parse_date(d, offset_min)) {
            if t.closed_ms >= to + 86_400_000 {
                return false;
            }
        }
        if let Some(i) = &self.inst {
            let i = i.trim().to_uppercase();
            if !i.is_empty() && t.base.to_uppercase() != i && !t.inst.to_uppercase().contains(&i) {
                return false;
            }
        }
        if let Some(d) = &self.dir {
            if dir_name(t.dir) != d {
                return false;
            }
        }
        if self.account_id.is_some_and(|a| a != account) {
            return false;
        }
        match self.outcome.as_deref() {
            Some("win") if t.net <= 0.0 => return false,
            Some("loss") if t.net > 0.0 => return false,
            _ => {}
        }
        match self.rule.as_deref() {
            None | Some("") => {}
            Some("any") if tags.is_empty() => return false,
            Some("none") if !tags.is_empty() => return false,
            Some("any" | "none") => {}
            Some(r) if !tags.contains(&r) => return false,
            Some(_) => {}
        }
        let h = t.hold_ms() as f64 / 3_600_000.0;
        if self.min_hold_hours.is_some_and(|m| h < m) || self.max_hold_hours.is_some_and(|m| h > m)
        {
            return false;
        }
        if self.min_net.is_some_and(|m| t.net < m) || self.max_net.is_some_and(|m| t.net > m) {
            return false;
        }
        if self.liquidated.is_some_and(|l| l != t.liquidated) {
            return false;
        }
        true
    }
}

pub const GROUP_BY: &[&str] = &[
    "day",
    "week",
    "month",
    "year",
    "weekday",
    "open_hour",
    "instrument",
    "direction",
    "hold",
    "rule",
    "account",
    "leverage",
];

const WEEKDAYS: [&str; 7] = [
    "1 Mon", "2 Tue", "3 Wed", "4 Thu", "5 Fri", "6 Sat", "7 Sun",
];

/// Group keys of one trade (a trade with several rule tags is in several groups; one with none in "none").
fn keys(by: &str, account: i64, t: &Trip, tags: &[&str], off: i32) -> Vec<String> {
    let day = local_day(t.closed_ms, off);
    let one = |s: String| vec![s];
    match by {
        "day" => one(day_string(day)),
        // Weeks start on Monday; the key is that Monday.
        "week" => one(day_string(day - (day + 3).rem_euclid(7))),
        "month" => one(day_string(day)[..7].to_string()),
        "year" => one(day_string(day)[..4].to_string()),
        "weekday" => one(WEEKDAYS[(local_day(t.opened_ms, off) + 3).rem_euclid(7) as usize].into()),
        "open_hour" => {
            let min = (t.opened_ms + off as i64 * 60_000)
                .div_euclid(60_000)
                .rem_euclid(1440);
            one(format!("{:02}:00", min / 60))
        }
        "instrument" => one(t.base.clone()),
        "direction" => one(dir_name(t.dir).into()),
        "hold" => {
            let h = t.hold_ms() as f64 / 3_600_000.0;
            let (i, b) = HOLD_BUCKETS
                .iter()
                .enumerate()
                .find(|(_, (_, lo, hi))| h >= *lo && h < *hi)
                .unwrap_or((
                    HOLD_BUCKETS.len() - 1,
                    &HOLD_BUCKETS[HOLD_BUCKETS.len() - 1],
                ));
            one(format!("{} {}", i + 1, b.0))
        }
        "rule" if tags.is_empty() => one("none".into()),
        "rule" => tags.iter().map(|s| s.to_string()).collect(),
        "account" => one(account.to_string()),
        "leverage" => one(match t.leverage {
            None => "unknown".into(),
            Some(l) if l <= 3.0 => "a ≤3x".into(),
            Some(l) if l <= 10.0 => "b 3–10x".into(),
            Some(l) if l <= 25.0 => "c 10–25x".into(),
            Some(_) => "d >25x".into(),
        }),
        _ => one(String::new()),
    }
}

/// Results per group, in key order. `by` must be one of `GROUP_BY`.
pub fn group(
    trips: &[(i64, &Trip, &[&str])],
    by: &str,
    offset_min: i32,
) -> Result<Vec<Group>, String> {
    if !GROUP_BY.contains(&by) {
        return Err(format!("group_by must be one of {}", GROUP_BY.join(", ")));
    }
    let mut m: std::collections::BTreeMap<String, Vec<&Trip>> = Default::default();
    for (a, t, tags) in trips {
        for k in keys(by, *a, t, tags, offset_min) {
            m.entry(k).or_default().push(t);
        }
    }
    Ok(m.into_iter()
        .map(|(key, v)| Group {
            key,
            s: summary(&v),
        })
        .collect())
}

/// Largest run of consecutive losing (or winning) trades by close time.
pub fn streaks(trips: &[&Trip]) -> (usize, usize) {
    let mut v: Vec<&&Trip> = trips.iter().collect();
    v.sort_by_key(|t| t.closed_ms);
    let (mut w, mut l, mut bw, mut bl) = (0, 0, 0, 0);
    for t in v {
        if t.net > 0.0 {
            w += 1;
            l = 0;
        } else {
            l += 1;
            w = 0;
        }
        bw = usize::max(bw, w);
        bl = usize::max(bl, l);
    }
    (bw, bl)
}

pub fn dir_of(s: &str) -> Option<Dir> {
    match s {
        "long" => Some(Dir::Long),
        "short" => Some(Dir::Short),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trip(base: &str, dir: Dir, opened: i64, closed: i64, net: f64) -> Trip {
        Trip {
            key: format!("{base}{opened}"),
            inst: format!("{base}-USDT-SWAP"),
            base: base.into(),
            dir,
            opened_ms: opened,
            closed_ms: closed,
            entry_px: 1.0,
            exit_px: 1.0,
            max_qty: 1.0,
            notional: 100.0,
            gross: net,
            fee: 0.0,
            funding: 0.0,
            net,
            liquidated: false,
            carried: false,
            leverage: Some(5.0),
            facts: None,
        }
    }

    #[test]
    fn dates_round_trip() {
        for s in ["1970-01-01", "2000-02-29", "2026-12-18", "2024-03-01"] {
            let ms = parse_date(s, 0).unwrap();
            assert_eq!(day_string(local_day(ms, 0)), s);
            // At UTC+8, local midnight is 8 hours earlier in UTC.
            assert_eq!(parse_date(s, 480).unwrap(), ms - 8 * 3_600_000);
        }
        assert_eq!(
            local_time(parse_date("2026-12-18", 480).unwrap() + 90 * 60_000, 480),
            "2026-12-18 01:30"
        );
        assert!(parse_date("2026-13-01", 0).is_none());
    }

    #[test]
    fn filter_and_group() {
        let d = |s: &str| parse_date(s, 0).unwrap();
        let h = 3_600_000;
        let a = trip(
            "BTC",
            Dir::Long,
            d("2026-12-14") + 9 * h,
            d("2026-12-14") + 10 * h,
            50.0,
        ); // Monday
        let b = trip(
            "ETH",
            Dir::Short,
            d("2026-12-15") + h,
            d("2026-12-16") + 3 * h,
            -30.0,
        );
        let c = trip(
            "BTC",
            Dir::Short,
            d("2026-12-20") + 22 * h,
            d("2026-12-21") + h,
            -10.0,
        ); // Sunday open
        let no: &[&str] = &[];
        let tagged: &[&str] = &["long_hold"];
        let rows = vec![(1, &a, no), (2, &b, tagged), (1, &c, no)];
        let f = TradeFilter {
            inst: Some("btc".into()),
            ..Default::default()
        };
        let hit: Vec<_> = rows
            .iter()
            .filter(|(ac, t, tg)| f.matches(*ac, t, tg, 0))
            .collect();
        assert_eq!(hit.len(), 2);
        let f = TradeFilter {
            from: Some("2026-12-15".into()),
            to: Some("2026-12-16".into()),
            ..Default::default()
        };
        let hit: Vec<_> = rows
            .iter()
            .filter(|(ac, t, tg)| f.matches(*ac, t, tg, 0))
            .collect();
        assert_eq!(hit.len(), 1, "to is inclusive of its whole day");
        let f = TradeFilter {
            rule: Some("any".into()),
            outcome: Some("loss".into()),
            ..Default::default()
        };
        assert!(f.matches(2, &b, tagged, 0) && !f.matches(1, &c, no, 0));

        let g = group(&rows, "weekday", 0).unwrap();
        assert_eq!(
            g.iter().map(|g| g.key.as_str()).collect::<Vec<_>>(),
            ["1 Mon", "2 Tue", "7 Sun"]
        );
        let g = group(&rows, "week", 0).unwrap();
        assert_eq!(g[0].key, "2026-12-14");
        assert_eq!(g[0].s.n, 2);
        let g = group(&rows, "rule", 0).unwrap();
        assert_eq!((g[0].key.as_str(), g[0].s.n), ("long_hold", 1));
        let g = group(&rows, "hold", 0).unwrap();
        assert_eq!(g[0].key, "2 30m-2h");
        assert!(group(&rows, "color", 0).is_err());
        assert_eq!(streaks(&[&a, &b, &c]), (1, 2));
        assert!(TradeFilter {
            from: Some("12/01".into()),
            ..Default::default()
        }
        .check()
        .is_err());
    }
}
