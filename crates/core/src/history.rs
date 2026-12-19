//! Rule checks on closed trades ("what breaking each rule cost you"): `rules.core`'s, re-exported, over the app's
//! [`Trip`]. Live-only rules (stop placement, risk at the stop) cannot be judged from history and are not here.

use crate::Trip;

pub use sealpilot_rules::history::{dir_name, local_day, tag_rules, HistTrip, HISTORY_RULES};

impl HistTrip for Trip {
    fn dir(&self) -> crate::Dir {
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
        self.facts.as_ref().map(|f| f.adds_loser)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FillFacts;
    use crate::{Dir, RuleSettings};

    fn trip(open_h: f64, close_h: f64, net: f64, notional: f64, dir: Dir) -> Trip {
        Trip {
            key: format!("{open_h}"),
            inst: "BTCUSDT".into(),
            base: "BTC".into(),
            dir,
            opened_ms: (open_h * 3_600_000.0) as i64,
            closed_ms: (close_h * 3_600_000.0) as i64,
            entry_px: 1.0,
            exit_px: 1.0,
            max_qty: notional,
            notional,
            gross: net,
            fee: 0.0,
            funding: 0.0,
            net,
            liquidated: false,
            carried: false,
            leverage: None,
            facts: None,
        }
    }

    #[test]
    fn loss_cap_hold_and_add_loser() {
        let mut t = trip(0.0, 50.0, -80.0, 100.0, Dir::Long);
        t.facts = Some(FillFacts {
            fills: 3,
            orders: 3,
            taker_share: 1.0,
            adds: 1,
            adds_loser: 1,
        });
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
    }

    #[test]
    fn crowded_counts_open_same_direction() {
        let ts: Vec<Trip> = (0..4)
            .map(|i| trip(i as f64, 10.0, 1.0, 1.0, Dir::Long))
            .collect();
        let refs: Vec<&Trip> = ts.iter().collect();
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
    fn switched_off_rules_are_skipped() {
        let t = trip(0.0, 50.0, -80.0, 100.0, Dir::Long);
        let mut r = RuleSettings::default();
        r.enabled.loss_cap = false;
        r.enabled.long_hold = false;
        assert!(tag_rules(&[&t], &r, 0)[0].is_empty());
    }
}
