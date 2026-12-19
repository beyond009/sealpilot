//! The context a custom rule sees (`ctx` in docs/custom-rules.md), and the reminder rule its alerts follow. Shared
//! by `rules.custom` (on `live.pass@1`) and the app's replay test.

use crate::sandbox::RuleAlert;
use sealpilot_rules::{Dir, RuleSettings};
use serde::Serialize;
use std::collections::BTreeMap;

pub fn side(d: Dir) -> &'static str {
    match d {
        Dir::Long => "long",
        Dir::Short => "short",
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CtxAccount {
    pub id: i64,
    pub label: String,
    pub exchange: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CtxPosition {
    pub account: i64,
    pub account_label: String,
    pub symbol: String,
    pub base: String,
    pub side: &'static str,
    pub qty: f64,
    pub entry: f64,
    pub mark: Option<f64>,
    pub upl: Option<f64>,
    pub notional: f64,
    pub leverage: Option<f64>,
    pub liq_price: Option<f64>,
    pub opened_at: i64,
    pub max_qty: f64,
    pub max_notional: f64,
    pub stop_covered: Option<f64>,
    pub stop_loss: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CtxStop {
    pub account: i64,
    pub symbol: String,
    pub side: &'static str,
    pub trigger: f64,
    pub share: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CtxOrder {
    pub account: i64,
    pub symbol: String,
    pub side: String,
    pub position_side: Option<&'static str>,
    pub price: f64,
    pub qty: f64,
    #[serde(rename = "type")]
    pub kind: String,
    pub reduce_only: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CtxTrade {
    pub account: i64,
    pub account_label: String,
    pub symbol: String,
    pub base: String,
    pub side: &'static str,
    pub opened_at: i64,
    pub closed_at: i64,
    pub entry: f64,
    pub exit: f64,
    pub max_qty: f64,
    pub notional: f64,
    pub gross: f64,
    pub fees: f64,
    pub funding: f64,
    pub net: f64,
    pub liquidated: bool,
    pub leverage: Option<f64>,
    pub adds: Option<u32>,
    pub adds_to_loser: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ctx<'a> {
    pub now: i64,
    pub replay: bool,
    pub day_start: i64,
    pub tz_offset_min: i32,
    pub lang: &'a str,
    pub accounts: &'a [CtxAccount],
    pub positions: Vec<CtxPosition>,
    pub stops: Vec<CtxStop>,
    pub orders: Vec<CtxOrder>,
    pub day_pnl: f64,
    pub day_pnl_by_account: BTreeMap<String, f64>,
    pub settings: &'a RuleSettings,
}

/// Whether an alert with this key goes out now, by the same rule as the built-in ones: once per key,
/// or again after `remind_min`. Records the send.
pub fn due(sent: &mut BTreeMap<String, i64>, key: &str, a: &RuleAlert, now: i64) -> bool {
    if let Some(last) = sent.get(key) {
        match a.remind_min {
            Some(m) if (now - last) as f64 >= m * 60_000.0 => {}
            _ => return false,
        }
    }
    sent.insert(key.to_string(), now);
    true
}
