//! `RuleSet@1`, the kernel-defined rule format, and the `RuleEngine` service (kind `rules`).
//!
//! The owner's rules are one document, stored by the app (the `rules` settings row) and read through
//! `ctx.journal().rules()` (`read:rules`). `RuleSet@1` is its rule part: limits, switches and the watchlist.
//! Fields an engine does not know are kept in `extra` and written back unchanged, so engines and the app can
//! add settings without a new version.
//!
//! A rule engine (`rules.core` built in, `rules.custom` with the owner's scripts, marketplace engines later)
//! provides [`RuleEngine`], listens to `live.pass@1`, `trade.closed@1` and `account.event@1`, and emits
//! `rule.broken@1`. The kernel does not evaluate rules itself. The app checks [`active_engines`] before it lets
//! the owner turn off the last engine.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::events::{LivePass, RuleBroken};
use crate::services::Service;

/// The rule format version this kernel defines.
pub const RULESET_VERSION: u32 = 1;

/// `RuleSet@1`: the owner's trading rules. The JSON shape matches the rule fields of the app's settings row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleSet {
    /// Largest loss allowed on one trade, USD, measured at the stop price.
    pub max_loss_usd: f64,
    /// All stops together may risk at most this many times `max_loss_usd`.
    pub max_open_risk_mult: f64,
    pub max_hold_hours: f64,
    pub cooldown_after_win_min: f64,
    pub daily_loss_limit_usd: f64,
    pub max_same_direction: u32,
    /// Base assets the owner trades on purpose; empty: no list.
    pub watchlist: Vec<String>,
    /// A new position may go this long without a stop.
    pub no_stop_grace_min: f64,
    /// Repeat an unresolved no-stop alert this often.
    pub remind_min: f64,
    /// Rule switches by rule id (`no_stop`, `risk_cap`, …). A missing id is on.
    pub enabled: BTreeMap<String, bool>,
    /// Minutes east of UTC where the trading day starts.
    pub tz_offset_min: i32,
    /// `en` or `zh`.
    pub alert_lang: String,
    /// Everything else in the document, kept as is.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for RuleSet {
    fn default() -> Self {
        RuleSet {
            max_loss_usd: 0.0,
            max_open_risk_mult: 0.0,
            max_hold_hours: 0.0,
            cooldown_after_win_min: 0.0,
            daily_loss_limit_usd: 0.0,
            max_same_direction: 0,
            watchlist: Vec::new(),
            no_stop_grace_min: 0.0,
            remind_min: 0.0,
            enabled: BTreeMap::new(),
            tz_offset_min: 0,
            alert_lang: "en".into(),
            extra: serde_json::Map::new(),
        }
    }
}

impl RuleSet {
    /// Reads the rules document (any JSON object; missing fields take defaults).
    pub fn from_json(v: &serde_json::Value) -> Result<RuleSet> {
        Ok(serde_json::from_value(v.clone())?)
    }

    pub fn is_on(&self, rule: &str) -> bool {
        self.enabled.get(rule).copied().unwrap_or(true)
    }
}

/// A rule an engine checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleInfo {
    pub id: String,
    /// Display name, English.
    pub name: String,
    #[serde(default)]
    pub name_zh: Option<String>,
}

/// Evaluates rules and emits `rule.broken@1` (kind `rules`, provided by `rules.*` plugins).
#[async_trait]
pub trait RuleEngine: Send + Sync + 'static {
    /// The rules this engine checks (for the rules page and the "risk control off" guard).
    fn rules(&self) -> Vec<RuleInfo>;

    /// Checks one pass without emitting or remembering anything (previews and tests). Engines that keep state
    /// between passes answer from a copy of it.
    async fn check(&self, rules: &RuleSet, pass: &LivePass) -> Result<Vec<RuleBroken>>;
}

impl Service for dyn RuleEngine {
    const NAME: &'static str = "rules";
}

/// Providers of `RuleEngine` that are running now (plugin ids).
pub fn active_engines(k: &crate::Kernel) -> Vec<String> {
    k.services()
        .into_iter()
        .filter(|s| s.kind == <dyn RuleEngine as Service>::NAME)
        .filter_map(|s| s.provider)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_unknown_fields() {
        let v = serde_json::json!({
            "max_loss_usd": 50.0, "enabled": {"no_stop": false}, "push_orders": true, "report_at": "22:00"
        });
        let r = RuleSet::from_json(&v).unwrap();
        assert_eq!(r.max_loss_usd, 50.0);
        assert!(!r.is_on("no_stop"));
        assert!(r.is_on("risk_cap"));
        let back = serde_json::to_value(&r).unwrap();
        assert_eq!(back["push_orders"], true);
        assert_eq!(back["report_at"], "22:00");
    }
}
