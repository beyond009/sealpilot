//! Which backups to keep: the newest of each of the last 7 days, 4 ISO weeks and 6 months that have a backup
//! (UTC), plus always the newest one. The same rule prunes the local folder and the GitHub release.

use chrono::{DateTime, Datelike, Utc};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub daily: usize,
    pub weekly: usize,
    pub monthly: usize,
}

/// A calendar bucket of a moment: (year, day of year), (ISO year, ISO week) or (year, month).
type Bucket = fn(&DateTime<Utc>) -> (i32, u32);

pub const POLICY: Policy = Policy {
    daily: 7,
    weekly: 4,
    monthly: 6,
};

/// The names to delete out of `items` (name, when made). Names that appear twice are judged once.
pub fn to_delete(items: &[(String, DateTime<Utc>)], p: Policy) -> Vec<String> {
    let mut sorted: Vec<&(String, DateTime<Utc>)> = items.iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    let mut keep: HashSet<&str> = HashSet::new();
    if let Some(first) = sorted.first() {
        keep.insert(&first.0);
    }
    let rules: [(usize, Bucket); 3] = [
        (p.daily, |t| (t.year(), t.ordinal())),
        (p.weekly, |t| {
            let w = t.iso_week();
            (w.year(), w.week())
        }),
        (p.monthly, |t| (t.year(), t.month())),
    ];
    for (n, bucket) in rules {
        let mut last = None;
        let mut kept = 0;
        for (name, at) in &sorted {
            if kept >= n {
                break;
            }
            let b = bucket(at);
            if last != Some(b) {
                keep.insert(name);
                kept += 1;
                last = Some(b);
            }
        }
    }
    let mut out: Vec<String> = sorted
        .iter()
        .filter(|(n, _)| !keep.contains(n.as_str()))
        .map(|(n, _)| n.clone())
        .collect();
    out.dedup();
    out
}
