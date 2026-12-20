//! Events v1 (RFC §6) as plain serde types. Payloads are self-contained: no other workspace crate is needed to
//! read them. Accounts are the app's numeric account ids; prices and sizes are `f64` as elsewhere in SealPilot.

use serde::{Deserialize, Serialize};

use crate::bus::{Event, Query, Waterfall};

/// Buy or sell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Buy,
    Sell,
}

/// Long or short.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dir {
    Long,
    Short,
}

/// `fill@1` (durable): one execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub account: i64,
    pub inst: String,
    pub side: Side,
    pub px: f64,
    /// Base-asset quantity.
    pub qty: f64,
    /// Signed fee in USD (a cost is negative).
    pub fee: f64,
    /// Exchange time, ms.
    pub ts: i64,
    pub trade_id: String,
}
impl Event for Fill {
    const NAME: &'static str = "fill";
    const VERSION: u32 = 1;
    const DURABLE: bool = true;
}

/// `trade.opened@1` (durable).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TradeOpened {
    pub account: i64,
    /// Stable trip key inside the account.
    pub key: String,
    pub base: String,
    pub dir: Dir,
    pub opened_ms: i64,
    pub entry_px: f64,
    pub qty: f64,
    pub notional: f64,
    pub leverage: Option<f64>,
    /// When the monitor first saw the position (additive; absent from older events).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_seen_ms: Option<i64>,
}
impl Event for TradeOpened {
    const NAME: &'static str = "trade.opened";
    const VERSION: u32 = 1;
    const DURABLE: bool = true;
}

/// `trade.updated@1`: a live position changed size or mark.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TradeUpdated {
    pub account: i64,
    pub key: String,
    pub qty: f64,
    pub avg_px: f64,
    /// Unrealized PnL, USD.
    pub upl: f64,
}
impl Event for TradeUpdated {
    const NAME: &'static str = "trade.updated";
    const VERSION: u32 = 1;
}

/// A closed round trip (open → flat), as carried by `trade.closed@1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trip {
    pub key: String,
    pub inst: String,
    pub base: String,
    pub dir: Dir,
    pub opened_ms: i64,
    pub closed_ms: i64,
    pub entry_px: f64,
    pub exit_px: f64,
    /// Largest size held, base asset.
    pub max_qty: f64,
    /// `max_qty × entry_px`.
    pub notional: f64,
    pub gross: f64,
    /// Fees, negative = cost.
    pub fee: f64,
    pub funding: f64,
    pub net: f64,
    pub liquidated: bool,
    /// Opened before the data starts: open time and entry are estimates.
    pub carried: bool,
    pub leverage: Option<f64>,
}

/// `trade.closed@1` (durable).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TradeClosed {
    pub account: i64,
    pub key: String,
    /// The trip from synced history (real fees and funding) when the sync found it; otherwise built from the
    /// live view with the exchange's reported result.
    pub trip: Trip,
    /// The trip's key in the synced history (`trips.trip_key`), when the sync found it (additive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_key: Option<String>,
    /// The exchange's result for the close, as the live monitor got it (additive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported: Option<crate::exchange::CloseResult>,
    /// The position as the live monitor watched it (additive): rules about the close (loss cap, size after a
    /// win) judge what the owner saw, while `trip` is what the exchange booked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<SeenClose>,
    /// A synthetic trade from the owner's pipeline self-test (additive): never logged, heard only by the
    /// official rules engines ([`crate::TEST_HEARS`]), which must not remember it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub test: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// The live monitor's view of a closed position: its first and last sighting and its largest size.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SeenClose {
    pub opened_ms: i64,
    pub closed_ms: i64,
    /// Largest notional held (USD).
    pub max_notional: f64,
    /// The last mark price seen.
    pub last_px: f64,
}
impl Event for TradeClosed {
    const NAME: &'static str = "trade.closed";
    const VERSION: u32 = 1;
    const DURABLE: bool = true;
    fn is_test(&self) -> bool {
        self.test
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warn,
    Breach,
}

/// `rule.broken@1` (durable).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleBroken {
    pub account: i64,
    /// The trip, when the rule is about one trade.
    pub key: Option<String>,
    pub rule_id: String,
    pub severity: Severity,
    pub message: String,
    /// The engine's de-duplication key (`no_stop|<trip>|<opened>`, …); the alert store keys on it (additive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alert_key: Option<String>,
    /// When the rule broke, ms (additive; absent: when the event was emitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<i64>,
    /// The engine's structured message (for `rules.core`, the `Message` JSON), so sinks can render it in the
    /// owner's language. Account labels in it are masked (additive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<serde_json::Value>,
    /// The message as a translation key (for `rules.core`, the message type: `no_stop`, `risk_cap`, …), so the
    /// browser and the notifications render it in the reader's language (additive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg_key: Option<String>,
    /// The key's parameters (labels masked) (additive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
    /// The engine's answer to a self-test trade (additive): never logged and heard by no plugin, only by the
    /// app's tap, where the self-test collects it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub test: bool,
}
impl Event for RuleBroken {
    const NAME: &'static str = "rule.broken";
    const VERSION: u32 = 1;
    const DURABLE: bool = true;
    fn is_test(&self) -> bool {
        self.test
    }
}

/// `day.closed@1` (durable): the owner's local day ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayClosed {
    /// `YYYY-MM-DD` in `tz`.
    pub day: String,
    /// IANA zone name.
    pub tz: String,
}
impl Event for DayClosed {
    const NAME: &'static str = "day.closed";
    const VERSION: u32 = 1;
    const DURABLE: bool = true;
}

/// `checkin.saved@1` (durable).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckinSaved {
    pub day: String,
}
impl Event for CheckinSaved {
    const NAME: &'static str = "checkin.saved";
    const VERSION: u32 = 1;
    const DURABLE: bool = true;
}

/// `health.day@1` (durable).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthDay {
    pub day: String,
}
impl Event for HealthDay {
    const NAME: &'static str = "health.day";
    const VERSION: u32 = 1;
    const DURABLE: bool = true;
}

/// `note.saved@1` (durable): the owner saved, changed or cleared the note on a closed trade (`journal.notes`).
/// Read the note through [`Journal::notes`](crate::Journal::notes); listening needs `read:trades` and
/// `read:notes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteSaved {
    pub account: i64,
    /// The trip key.
    pub key: String,
    /// The note was cleared (nothing written any more).
    #[serde(default)]
    pub removed: bool,
}
impl Event for NoteSaved {
    const NAME: &'static str = "note.saved";
    const VERSION: u32 = 1;
    const DURABLE: bool = true;
}

/// `plan.saved@1` (durable): the owner saved, changed or cleared the plan of an open position
/// (`journal.plans`). Listening needs `read:trades` and `read:plans`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanSaved {
    pub account: i64,
    pub base: String,
    pub dir: Dir,
    pub opened_ms: i64,
    #[serde(default)]
    pub removed: bool,
}
impl Event for PlanSaved {
    const NAME: &'static str = "plan.saved";
    const VERSION: u32 = 1;
    const DURABLE: bool = true;
}

/// `settings.changed@1`: a plugin's configuration changed. The kernel emits it after `configure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsChanged {
    pub plugin: String,
}
impl Event for SettingsChanged {
    const NAME: &'static str = "settings.changed";
    const VERSION: u32 = 1;
}

/// `alert.render@1` (waterfall): plugins may reword or annotate an alert before it is shown or sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertRender {
    pub text: String,
    pub lang: String,
    #[serde(default)]
    pub context: serde_json::Value,
}
impl Event for AlertRender {
    const NAME: &'static str = "alert.render";
    const VERSION: u32 = 1;
}
impl Waterfall for AlertRender {}

/// One chat message for a model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmMessage {
    /// `system`, `user` or `assistant`.
    pub role: String,
    pub content: String,
}

impl LlmMessage {
    pub fn system(c: impl Into<String>) -> Self {
        LlmMessage {
            role: "system".into(),
            content: c.into(),
        }
    }
    pub fn user(c: impl Into<String>) -> Self {
        LlmMessage {
            role: "user".into(),
            content: c.into(),
        }
    }
    pub fn assistant(c: impl Into<String>) -> Self {
        LlmMessage {
            role: "assistant".into(),
            content: c.into(),
        }
    }
}

/// `llm.request@1` (waterfall): every model request passes it; the kernel's privacy filter runs after it, last.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmRequest {
    pub messages: Vec<LlmMessage>,
    /// Tool definitions, in the provider-neutral JSON shape `{name, description, parameters}`.
    #[serde(default)]
    pub tools: Vec<serde_json::Value>,
    /// Why the request is made, as declared in the manifest.
    pub purpose: String,
    /// The plugin making the request. Set by the kernel; waterfall changes to it are discarded.
    pub plugin: String,
}
impl Event for LlmRequest {
    const NAME: &'static str = "llm.request";
    const VERSION: u32 = 1;
}
impl Waterfall for LlmRequest {}

/// `trade.stop_price@1` (ask): who knows this trade's stop? Journal answers at 10, plans at 20, the monitor's
/// cover at 30; the first answer wins, so a stop written in the trade's note beats the plan's.
///
/// `base` and `dir` were added to version 1 additively (absent in older askers' payloads, `None` then): a plan is
/// keyed by account, asset, direction and open time, not by trip key, so `journal.plans` answers only when both
/// are given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeStopPrice {
    pub account: i64,
    pub key: String,
    pub opened_ms: i64,
    /// The trade's asset (`BTC`), as in [`Trip::base`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// The trade's direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<Dir>,
}
impl Event for TradeStopPrice {
    const NAME: &'static str = "trade.stop_price";
    const VERSION: u32 = 1;
}
impl Query for TradeStopPrice {
    type Answer = f64;
}

/// Prios the RFC assigns to `trade.stop_price@1` answerers.
pub mod stop_price_prio {
    pub const JOURNAL: i32 = 10;
    pub const PLANS: i32 = 20;
    pub const MONITOR_COVER: i32 = 30;
}

/// A position as the live monitor tracks it (the JSON shape of `sealpilot_core::live::LiveTrip`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveTrip {
    pub key: String,
    pub account: i64,
    pub inst: String,
    pub base: String,
    pub dir: Dir,
    pub first_seen: i64,
    pub opened_ms: i64,
    pub entry: f64,
    pub mark: f64,
    pub qty: f64,
    pub upl: f64,
    pub notional: f64,
    /// Size and unrealized result at the previous pass.
    pub last_qty: f64,
    pub last_upl: f64,
    pub max_qty: f64,
    pub max_notional: f64,
    /// Share of the position covered by stops and the loss if they all fill.
    pub stop_frac: f64,
    pub stop_loss: f64,
    pub closed_ms: Option<i64>,
    #[serde(default)]
    pub first_full_ms: Option<i64>,
    #[serde(default)]
    pub first_stop: Option<f64>,
}

/// `live.pass@1`: one pass of the live monitor over every account (about every 20 s). Carries the exchange
/// views and the tracked positions after this pass. Rule engines evaluate it; it is not durable.
///
/// It covers every account, so a filtered `read:trades{accounts=[..]}` grant does not hear it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LivePass {
    pub ts: i64,
    /// Start of the owner's trading day, ms.
    pub day: i64,
    /// What the exchanges returned.
    pub positions: Vec<crate::exchange::ExPosition>,
    pub stops: Vec<crate::exchange::ExStop>,
    pub orders: Vec<crate::exchange::ExOrder>,
    /// Realized result since the start of the trading day, per account id.
    pub day_pnl: std::collections::BTreeMap<i64, f64>,
    /// Accounts that could not be read this pass (their positions are kept as they were).
    pub failed: Vec<i64>,
    /// Tracked open positions, by trip key, after this pass.
    pub trips: std::collections::BTreeMap<String, LiveTrip>,
    /// Keys of positions first seen in this pass.
    pub opened: Vec<String>,
    /// Positions that went flat in this pass.
    pub closed: Vec<LiveTrip>,
}
impl Event for LivePass {
    const NAME: &'static str = "live.pass";
    const VERSION: u32 = 1;
}

/// `account.event@1`: something an account's private stream reported (an order changed, a near-liquidation
/// warning, a risk level). Not durable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountEvent {
    pub account: i64,
    pub ts: i64,
    pub event: crate::exchange::StreamEvent,
}
impl Event for AccountEvent {
    const NAME: &'static str = "account.event";
    const VERSION: u32 = 1;
}
