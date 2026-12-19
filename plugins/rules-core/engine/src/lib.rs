//! `rules.core`'s rules as pure functions: the live checks, the checks on closed trades ("what breaking each rule
//! cost"), the settings with their thresholds and switches, and the alert texts. No I/O and no clock: the caller
//! passes positions, trades, settings and the time, so the same inputs give the same alerts.
//!
//! The `rules.core` plugin (`plugins/rules-core`) runs these on `live.pass@1`, `trade.closed@1` and
//! `account.event@1`. `sealpilot-core` re-exports them for the monitor, the dashboard, the daily report and the
//! trial.

pub mod history;
pub mod live;
pub mod msg;
pub mod settings;

pub use history::{tag_rules, HistTrip, HISTORY_RULES};
pub use live::{check_pass, on_close, on_stream, LiveTrip, Pass, RuleState, StreamFact};
pub use msg::{render, rule_name, severity, Alert, Message, PosText, TripText};
pub use settings::{utc_label, RuleSettings, RuleSwitches, RULE_IDS};

use serde::{Deserialize, Serialize};

pub const MINUTE: i64 = 60_000;
pub const HOUR: i64 = 3_600_000;
pub const DAY: i64 = 86_400_000;

/// The side of a position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dir {
    Long,
    Short,
}

/// Start of the trading day containing `ms`, for a day that starts at local midnight `offset_min` east of UTC.
pub fn day_start(ms: i64, offset_min: i32) -> i64 {
    let off = offset_min as i64 * MINUTE;
    (ms + off).div_euclid(DAY) * DAY - off
}

#[cfg(test)]
mod tests;
