//! The owner's rule settings: thresholds, switches and monitor options (the `rules` settings document,
//! `RuleSet@1` in the kernel). Pure: no I/O.

use serde::{Deserialize, Serialize};

/// The user's rule thresholds. Every rule can be switched off on its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleSettings {
    /// Largest loss allowed on one trade, in USD, measured at the stop price.
    pub max_loss_usd: f64,
    /// All stops together may risk at most this many times `max_loss_usd`.
    pub max_open_risk_mult: f64,
    pub max_hold_hours: f64,
    pub cooldown_after_win_min: f64,
    pub daily_loss_limit_usd: f64,
    pub max_same_direction: u32,
    /// Instruments (base assets) the user trades on purpose; empty = no list.
    pub watchlist: Vec<String>,
    /// A new position may go this long without a stop.
    pub no_stop_grace_min: f64,
    /// Repeat an unresolved no-stop alert this often.
    pub remind_min: f64,
    pub enabled: RuleSwitches,
    /// Minutes east of UTC where the trading day starts (the daily limit and the daily report use it).
    /// With `tz_name` set the server works it out from that zone for the current moment.
    pub tz_offset_min: i32,
    /// IANA time zone, e.g. "Asia/Shanghai"; None = the fixed `tz_offset_min`.
    pub tz_name: Option<String>,
    /// Where the zone came from: "default" (UTC until the app is first opened), "browser" (taken
    /// from the browser, follows it) or "manual" (set on the rules page; the browser never replaces it).
    pub tz_source: String,
    /// Language of alert messages: "en" or "zh".
    pub alert_lang: String,
    /// Also push every new, filled and cancelled order (not only rule alerts).
    pub push_orders: bool,
    /// When a position opens, ask for its plan; when it closes, ask for a note (each with a link).
    pub note_prompts: bool,
    /// Send a daily report at `report_at` (HH:MM, local to `tz_offset_min`).
    pub daily_report: bool,
    pub report_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleSwitches {
    pub no_stop: bool,
    pub risk_cap: bool,
    pub open_risk: bool,
    pub add_loser: bool,
    pub long_hold: bool,
    pub crowded: bool,
    pub win_rush: bool,
    pub daily_limit: bool,
    pub loss_cap: bool,
    pub liquidation: bool,
    pub off_list: bool,
}

impl Default for RuleSwitches {
    fn default() -> Self {
        Self {
            no_stop: true,
            risk_cap: true,
            open_risk: true,
            add_loser: true,
            long_hold: true,
            crowded: true,
            win_rush: true,
            daily_limit: true,
            loss_cap: true,
            liquidation: true,
            off_list: false,
        }
    }
}

/// The built-in rules, in the order the Rules page lists them.
pub const RULE_IDS: &[&str] = &[
    "no_stop",
    "risk_cap",
    "open_risk",
    "add_loser",
    "long_hold",
    "crowded",
    "win_rush",
    "daily_limit",
    "loss_cap",
    "liquidation",
    "off_list",
];

impl RuleSwitches {
    /// The switch of a rule by id; unknown ids are on.
    pub fn is_on(&self, rule: &str) -> bool {
        match rule {
            "no_stop" => self.no_stop,
            "risk_cap" => self.risk_cap,
            "open_risk" => self.open_risk,
            "add_loser" => self.add_loser,
            "long_hold" => self.long_hold,
            "crowded" => self.crowded,
            "win_rush" => self.win_rush,
            "daily_limit" => self.daily_limit,
            "loss_cap" => self.loss_cap,
            "liquidation" => self.liquidation,
            "off_list" => self.off_list,
            _ => true,
        }
    }

    /// Turns a rule on or off; false for an unknown id.
    pub fn set(&mut self, rule: &str, on: bool) -> bool {
        let f = match rule {
            "no_stop" => &mut self.no_stop,
            "risk_cap" => &mut self.risk_cap,
            "open_risk" => &mut self.open_risk,
            "add_loser" => &mut self.add_loser,
            "long_hold" => &mut self.long_hold,
            "crowded" => &mut self.crowded,
            "win_rush" => &mut self.win_rush,
            "daily_limit" => &mut self.daily_limit,
            "loss_cap" => &mut self.loss_cap,
            "liquidation" => &mut self.liquidation,
            "off_list" => &mut self.off_list,
            _ => return false,
        };
        *f = on;
        true
    }
}

impl Default for RuleSettings {
    fn default() -> Self {
        Self {
            max_loss_usd: 50.0,
            max_open_risk_mult: 3.0,
            max_hold_hours: 48.0,
            cooldown_after_win_min: 30.0,
            daily_loss_limit_usd: 150.0,
            max_same_direction: 3,
            watchlist: Vec::new(),
            no_stop_grace_min: 5.0,
            remind_min: 60.0,
            enabled: RuleSwitches::default(),
            tz_offset_min: 0,
            tz_name: None,
            tz_source: "default".into(),
            alert_lang: "en".into(),
            push_orders: false,
            note_prompts: true,
            daily_report: true,
            report_at: "23:55".into(),
        }
    }
}

/// "UTC+8", "UTC-3:30", "UTC+0".
pub fn utc_label(offset_min: i32) -> String {
    let sign = if offset_min < 0 { '-' } else { '+' };
    let a = offset_min.abs();
    if a % 60 == 0 {
        format!("UTC{sign}{}", a / 60)
    } else {
        format!("UTC{sign}{}:{:02}", a / 60, a % 60)
    }
}

impl RuleSettings {
    /// Minutes after local midnight of the daily report.
    pub fn report_minute(&self) -> Option<i64> {
        let (h, m) = self.report_at.trim().split_once(':')?;
        let (h, m): (i64, i64) = (h.parse().ok()?, m.parse().ok()?);
        ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 60 + m)
    }

    /// Reasons the settings cannot be used, for the settings form.
    pub fn problems(&self) -> Vec<&'static str> {
        // NaN fails every check: `above` is false for it.
        fn above(x: f64, min: f64) -> bool {
            x > min
        }
        fn at_least(x: f64, min: f64) -> bool {
            x >= min
        }
        let mut p = Vec::new();
        if !above(self.max_loss_usd, 0.0) {
            p.push("max_loss_usd must be above 0");
        }
        if !at_least(self.max_open_risk_mult, 1.0) {
            p.push("max_open_risk_mult must be at least 1");
        }
        if !above(self.max_hold_hours, 0.0) {
            p.push("max_hold_hours must be above 0");
        }
        if !above(self.daily_loss_limit_usd, 0.0) {
            p.push("daily_loss_limit_usd must be above 0");
        }
        if self.max_same_direction == 0 {
            p.push("max_same_direction must be at least 1");
        }
        if !at_least(self.no_stop_grace_min, 0.0)
            || !above(self.remind_min, 0.0)
            || !at_least(self.cooldown_after_win_min, 0.0)
        {
            p.push("times must not be negative");
        }
        if !(-14 * 60..=14 * 60).contains(&self.tz_offset_min) {
            p.push("tz_offset_min must be within ±14 hours");
        }
        if !matches!(self.tz_source.as_str(), "default" | "browser" | "manual") {
            p.push("tz_source must be default, browser or manual");
        }
        if self.report_minute().is_none() {
            p.push("report_at must be a time like 23:55");
        }
        if !matches!(self.alert_lang.as_str(), "en" | "zh") {
            p.push("alert_lang must be en or zh");
        }
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        assert!(RuleSettings::default().problems().is_empty());
    }

    #[test]
    fn partial_json_keeps_defaults() {
        let s: RuleSettings = serde_json::from_str(r#"{"max_loss_usd": 80}"#).unwrap();
        assert_eq!(s.max_loss_usd, 80.0);
        assert_eq!(s.max_same_direction, 3);
        assert!(s.enabled.no_stop);
    }

    #[test]
    fn report_time() {
        let mut s = RuleSettings::default();
        assert_eq!(s.report_minute(), Some(23 * 60 + 55));
        s.report_at = "8:05".into();
        assert_eq!(s.report_minute(), Some(485));
        s.report_at = "24:00".into();
        assert!(s.report_minute().is_none());
        assert_eq!(s.problems(), vec!["report_at must be a time like 23:55"]);
    }

    #[test]
    fn switches_by_id() {
        let mut w = RuleSwitches::default();
        for id in RULE_IDS {
            assert_eq!(w.is_on(id), *id != "off_list", "{id}");
            assert!(w.set(id, false));
            assert!(!w.is_on(id));
        }
        assert!(!w.set("nope", true));
        assert!(w.is_on("custom"));
    }

    #[test]
    fn rejects_zero_limit() {
        let s = RuleSettings {
            max_loss_usd: 0.0,
            ..Default::default()
        };
        assert_eq!(s.problems(), vec!["max_loss_usd must be above 0"]);
    }
}
