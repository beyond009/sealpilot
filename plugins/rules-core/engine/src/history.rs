//! Rule checks on closed trades ("what breaking each rule cost you").
//! Live-only rules (stop placement, risk at the stop) cannot be judged from history and are not here.

use crate::{Dir, RuleSettings};

/// A closed trade as the history rules see it (the app's `Trip`, the kernel's `TripRecord`).
pub trait HistTrip {
    fn dir(&self) -> Dir;
    fn base(&self) -> &str;
    fn opened_ms(&self) -> i64;
    fn closed_ms(&self) -> i64;
    fn net(&self) -> f64;
    fn notional(&self) -> f64;
    fn liquidated(&self) -> bool;
    /// Open before the history starts: its opening cannot be judged.
    fn carried(&self) -> bool;
    /// Adds while the position was losing; None: unknown.
    fn adds_loser(&self) -> Option<u32>;
    fn hold_ms(&self) -> i64 {
        (self.closed_ms() - self.opened_ms()).max(0)
    }
}

/// Rules that can be checked on history, in display order.
pub const HISTORY_RULES: &[&str] = &[
    "loss_cap",
    "long_hold",
    "add_loser",
    "crowded",
    "win_rush",
    "daily_limit",
    "liquidation",
    "off_list",
];

/// Local day number of a timestamp (days since the epoch, shifted by the UTC offset).
pub fn local_day(ms: i64, offset_min: i32) -> i64 {
    (ms + offset_min as i64 * 60_000).div_euclid(86_400_000)
}

/// Rule tags for each trade (same order as `trips`). Trades of all accounts are judged together:
/// "too many positions in one direction" counts positions across accounts.
pub fn tag_rules<T: HistTrip>(
    trips: &[&T],
    r: &RuleSettings,
    offset_min: i32,
) -> Vec<Vec<&'static str>> {
    let mut by_close: Vec<usize> = (0..trips.len()).collect();
    by_close.sort_by_key(|&i| trips[i].closed_ms());
    let watch: Vec<String> = r.watchlist.iter().map(|w| w.to_uppercase()).collect();
    let e = &r.enabled;
    trips
        .iter()
        .map(|t| {
            let mut v = Vec::new();
            if e.loss_cap && t.net() < -r.max_loss_usd {
                v.push("loss_cap");
            }
            if e.long_hold && t.hold_ms() as f64 > r.max_hold_hours * 3_600_000.0 {
                v.push("long_hold");
            }
            if e.add_loser && t.adds_loser().is_some_and(|n| n > 0) {
                v.push("add_loser");
            }
            if e.crowded && !t.carried() {
                let same = trips
                    .iter()
                    .filter(|q| {
                        !std::ptr::eq(**q, *t)
                            && q.dir() == t.dir()
                            && q.opened_ms() < t.opened_ms()
                            && t.opened_ms() < q.closed_ms()
                    })
                    .count();
                if same >= r.max_same_direction as usize {
                    v.push("crowded");
                }
            }
            // The last trade closed before this one opened.
            let prev = by_close
                .iter()
                .rev()
                .map(|&i| trips[i])
                .find(|q| q.closed_ms() <= t.opened_ms());
            if e.win_rush && !t.carried() {
                if let Some(last) = prev {
                    let gap_min = (t.opened_ms() - last.closed_ms()) as f64 / 60_000.0;
                    if last.net() > 0.0
                        && gap_min < r.cooldown_after_win_min
                        && t.notional() > last.notional()
                    {
                        v.push("win_rush");
                    }
                }
            }
            if e.daily_limit && !t.carried() {
                let day = local_day(t.opened_ms(), offset_min);
                let lost: f64 = by_close
                    .iter()
                    .map(|&i| trips[i])
                    .filter(|q| {
                        q.closed_ms() <= t.opened_ms()
                            && local_day(q.closed_ms(), offset_min) == day
                    })
                    .map(|q| q.net())
                    .sum();
                if lost <= -r.daily_loss_limit_usd {
                    v.push("daily_limit");
                }
            }
            if e.liquidation && t.liquidated() {
                v.push("liquidation");
            }
            if e.off_list && !watch.is_empty() && !watch.contains(&t.base().to_uppercase()) {
                v.push("off_list");
            }
            v
        })
        .collect()
}

pub fn dir_name(d: Dir) -> &'static str {
    match d {
        Dir::Long => "long",
        Dir::Short => "short",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone)]
    struct T {
        dir: Dir,
        opened_ms: i64,
        closed_ms: i64,
        net: f64,
        notional: f64,
        liquidated: bool,
        carried: bool,
        adds_loser: Option<u32>,
        base: String,
    }

    impl HistTrip for T {
        fn dir(&self) -> Dir {
            self.dir
        }
        fn base(&self) -> &str {
            &self.base
        }
        fn opened_ms(&self) -> i64 {
            self.opened_ms
        }
        fn closed_ms(&self) -> i64 {
            self.closed_ms
        }
        fn net(&self) -> f64 {
            self.net
        }
        fn notional(&self) -> f64 {
            self.notional
        }
        fn liquidated(&self) -> bool {
            self.liquidated
        }
        fn carried(&self) -> bool {
            self.carried
        }
        fn adds_loser(&self) -> Option<u32> {
            self.adds_loser
        }
    }

    fn trip(open_h: f64, close_h: f64, net: f64, notional: f64, dir: Dir) -> T {
        T {
            dir,
            opened_ms: (open_h * 3_600_000.0) as i64,
            closed_ms: (close_h * 3_600_000.0) as i64,
            net,
            notional,
            liquidated: false,
            carried: false,
            adds_loser: None,
            base: "BTC".into(),
        }
    }

    #[test]
    fn loss_cap_hold_and_add_loser() {
        let mut t = trip(0.0, 50.0, -80.0, 100.0, Dir::Long);
        t.adds_loser = Some(1);
        let tags = tag_rules(&[&t], &RuleSettings::default(), 0);
        assert_eq!(tags[0], vec!["loss_cap", "long_hold", "add_loser"]);
    }

    #[test]
    fn win_rush_needs_bigger_size_soon_after_a_win() {
        let a = trip(0.0, 1.0, 10.0, 100.0, Dir::Long);
        let b = trip(1.2, 2.0, -5.0, 200.0, Dir::Long); // 12 min later, bigger
        let c = trip(3.0, 4.0, 5.0, 300.0, Dir::Long); // 60 min after a loss
        let tags = tag_rules(&[&a, &b, &c], &RuleSettings::default(), 0);
        assert_eq!(tags[1], vec!["win_rush"]);
        assert!(tags[2].is_empty());
        // Not bigger than the winner: no tag.
        let d = trip(1.2, 2.0, -5.0, 50.0, Dir::Long);
        assert!(tag_rules(&[&a, &d], &RuleSettings::default(), 0)[1].is_empty());
    }

    #[test]
    fn crowded_counts_open_same_direction() {
        let ts: Vec<T> = (0..4)
            .map(|i| trip(i as f64, 10.0, 1.0, 1.0, Dir::Long))
            .collect();
        let refs: Vec<&T> = ts.iter().collect();
        let tags = tag_rules(&refs, &RuleSettings::default(), 0);
        assert!(tags[3].contains(&"crowded"));
        assert!(!tags[2].contains(&"crowded"));
    }

    #[test]
    fn daily_limit_uses_local_day() {
        let a = trip(1.0, 2.0, -200.0, 1.0, Dir::Long);
        let b = trip(3.0, 4.0, 1.0, 1.0, Dir::Short);
        let tags = tag_rules(&[&a, &b], &RuleSettings::default(), 0);
        assert!(tags[1].contains(&"daily_limit"));
        // 02:00 UTC on day 0 is still the previous day at UTC-3.
        assert_eq!(local_day(2 * 3_600_000, -180), -1);
    }

    #[test]
    fn liquidation_and_off_list() {
        let mut t = trip(0.0, 1.0, -10.0, 1.0, Dir::Short);
        t.liquidated = true;
        t.base = "PEPE".into();
        let mut r = RuleSettings::default();
        assert_eq!(tag_rules(&[&t], &r, 0)[0], vec!["liquidation"]);
        r.enabled.off_list = true;
        r.watchlist = vec!["btc".into()];
        assert_eq!(tag_rules(&[&t], &r, 0)[0], vec!["liquidation", "off_list"]);
        r.watchlist.push("pepe".into());
        assert_eq!(tag_rules(&[&t], &r, 0)[0], vec!["liquidation"]);
    }

    #[test]
    fn carried_trades_are_not_judged_on_opening() {
        let a = trip(0.0, 1.0, 10.0, 100.0, Dir::Long);
        let mut b = trip(1.1, 2.0, -5.0, 200.0, Dir::Long);
        b.carried = true;
        assert!(tag_rules(&[&a, &b], &RuleSettings::default(), 0)[1].is_empty());
    }

    #[test]
    fn switched_off_rules_are_skipped() {
        let t = trip(0.0, 50.0, -80.0, 100.0, Dir::Long);
        let mut r = RuleSettings::default();
        r.enabled.loss_cap = false;
        r.enabled.long_hold = false;
        assert!(tag_rules(&[&t], &r, 0)[0].is_empty());
    }
}
