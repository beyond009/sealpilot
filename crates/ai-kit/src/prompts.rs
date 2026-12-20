//! What the model is told: the owner's rules, the rule names, their notes and tags, the time zone, and the
//! answer language. Shared by the `ai.*` plugins.

use crate::tools::Data;
use sealpilot_core::RuleSettings;
use sealpilot_kernel::Ctx;
use serde_json::{json, Value};

/// The user's rules, as the model needs them to judge trades.
pub fn rules_json(r: &RuleSettings) -> Value {
    let mut on: Vec<&str> = Vec::new();
    let e = &r.enabled;
    for (k, v) in [
        ("no_stop", e.no_stop),
        ("risk_cap", e.risk_cap),
        ("open_risk", e.open_risk),
        ("add_loser", e.add_loser),
        ("long_hold", e.long_hold),
        ("crowded", e.crowded),
        ("win_rush", e.win_rush),
        ("daily_limit", e.daily_limit),
        ("loss_cap", e.loss_cap),
        ("liquidation", e.liquidation),
        ("off_list", e.off_list),
    ] {
        if v {
            on.push(k);
        }
    }
    json!({
        "rules_on": on,
        "max_loss_per_trade_usd": r.max_loss_usd,
        "max_open_risk_multiple": r.max_open_risk_mult,
        "max_hold_hours": r.max_hold_hours,
        "cooldown_after_win_minutes": r.cooldown_after_win_min,
        "daily_loss_limit_usd": r.daily_loss_limit_usd,
        "max_positions_same_direction": r.max_same_direction,
        "stop_within_minutes": r.no_stop_grace_min,
        "watchlist": r.watchlist,
    })
}

pub const RULE_GLOSSARY: &str = "Rule names: no_stop = no stop order soon after opening; risk_cap = loss at the stop above the per-trade limit; \
open_risk = all stops together risk too much; add_loser = added to a losing position; long_hold = held longer than the limit; \
crowded = too many positions in one direction; win_rush = new trade too soon after a winning close; \
daily_limit = traded after the daily loss limit; loss_cap = closed loss above the per-trade limit; \
liquidation = liquidated or close to it; off_list = instrument not on the watchlist; \
custom = a rule the user wrote themselves, the alert text says what it checks; \
equity_floor = account equity fell to the floor the user set for this trial period: stop trading and review. \
In text for the user, describe a rule in plain words (\"a loss above your per-trade limit\"), not by its id.";

/// What the model should know about the user's own notes and tags.
pub fn journal_line(data: &Data) -> String {
    let n = data.noted();
    if n == 0 {
        return "The user has not written notes or tags on any trade yet.".into();
    }
    let tags: Vec<String> = data
        .tag_counts()
        .into_iter()
        .take(30)
        .map(|(t, c)| format!("{t} ({c})"))
        .collect();
    format!(
        "The user wrote notes, tags or a to-plan mark on {n} trades. Their own tags: {}. \
         Use my_tag, plan and has_note to filter or group by them; quote their notes when it helps.",
        if tags.is_empty() { "none".into() } else { tags.join(", ") }
    )
}

/// Exchange and kind of each account, never its label.
pub async fn accounts_json(ctx: &Ctx, data: &Data) -> Value {
    let list = ctx.accounts().list().await.unwrap_or_default();
    json!(list
        .into_iter()
        .map(|a| {
            let n = data.trips.iter().filter(|(x, _)| *x == a.id).count();
            json!({"account_id": a.id, "exchange": a.exchange, "kind": a.kind, "closed_trades": n})
        })
        .collect::<Vec<_>>())
}

pub fn tz_name(m: i32) -> String {
    let sign = if m < 0 { '-' } else { '+' };
    let a = m.abs();
    format!("UTC{sign}{}:{:02}", a / 60, a % 60)
}

/// The user's time zone for the model: "Asia/Shanghai (UTC+8:00)", or just the offset.
pub fn tz_label(rules: &RuleSettings, m: i32) -> String {
    match rules.tz_name.as_deref().map(str::trim) {
        Some(n) if !n.is_empty() => format!("{n} ({})", tz_name(m)),
        _ => tz_name(m),
    }
}

/// Cut text for push channels (some cut messages at 2000 characters).
pub fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    format!("{}…", s.chars().take(max - 1).collect::<String>())
}

/// Instruction for the answer language.
pub fn lang_line(lang: &str) -> &'static str {
    if lang == "zh" {
        "Write in Simplified Chinese (简体中文). Profit factor is 盈利因子, not 盈亏比 (that is average win / average loss)."
    } else {
        "Write in English."
    }
}

pub fn lang_of(l: &str) -> &'static str {
    if l == "zh" {
        "zh"
    } else {
        "en"
    }
}
