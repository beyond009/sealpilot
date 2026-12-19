//! Rule coach: suggests rule settings that fit the user's own history.
//!
//! The server works out the facts (loss sizes, hold times, re-entries after a win, daily losses, positions
//! open in one direction, instruments, what breaking each rule cost). The model only turns them into
//! a proposal, and the server checks every proposed value before showing it. Nothing is applied here:
//! the user picks the changes to keep and saves them on the rules endpoint like any other edit.

use super::features::{rules_json, RULE_GLOSSARY};
use super::tools::{round, summary_json, Data};
use super::{ai_error, ready, Feature, Run};
use crate::api::load_rules;
use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use sealpilot_core::history::local_day;
use sealpilot_core::query::{group, streaks};
use sealpilot_core::{Dir, RuleSettings, Trip};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

const MIN: i64 = 60_000;

/// Fields the coach may change, as JSON pointers into `RuleSettings`.
const FIELDS: &[&str] = &[
    "max_loss_usd",
    "max_open_risk_mult",
    "max_hold_hours",
    "cooldown_after_win_min",
    "daily_loss_limit_usd",
    "max_same_direction",
    "no_stop_grace_min",
    "watchlist",
    "enabled.no_stop",
    "enabled.risk_cap",
    "enabled.open_risk",
    "enabled.add_loser",
    "enabled.long_hold",
    "enabled.crowded",
    "enabled.win_rush",
    "enabled.daily_limit",
    "enabled.loss_cap",
    "enabled.liquidation",
    "enabled.off_list",
];

fn pct(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

fn groups_json(rows: &[(i64, &Trip, &[&str])], by: &str, tz: i32, limit: usize) -> Value {
    let mut g = group(rows, by, tz).unwrap_or_default();
    if by == "instrument" {
        g.sort_by_key(|g| std::cmp::Reverse(g.s.n));
    }
    Value::Array(
        g.iter()
            .take(limit)
            .map(|g| {
                json!({"group": g.key, "trades": g.s.n, "win_rate": round(g.s.win_rate, 2),
                       "net_usd": round(g.s.net, 0), "avg_loss_usd": round(g.s.avg_loss, 1)})
            })
            .collect(),
    )
}

fn bucket_json(m: BTreeMap<&'static str, Vec<&Trip>>) -> Value {
    Value::Object(
        m.into_iter()
            .map(|(k, v)| (k.to_string(), summary_json(&v)))
            .collect(),
    )
}

fn bucket_owned(v: Vec<(String, Vec<&Trip>)>) -> Value {
    Value::Object(v.into_iter().map(|(k, t)| (k, summary_json(&t))).collect())
}

/// What the history says about each rule, for the model.
pub fn facts(data: &Data, rules: &RuleSettings) -> Value {
    let tz = data.tz;
    let all: Vec<&Trip> = data.trips.iter().map(|(_, t)| t).collect();
    let rows: Vec<(i64, &Trip, &[&str])> = data
        .trips
        .iter()
        .zip(&data.tags)
        .map(|((a, t), g)| (*a, t, g.as_slice()))
        .collect();

    // Size of losing trades.
    let mut losses: Vec<f64> = all.iter().filter(|t| t.net < 0.0).map(|t| -t.net).collect();
    losses.sort_by(f64::total_cmp);
    let total_loss: f64 = losses.iter().sum();
    let worst_tenth: f64 = losses.iter().rev().take(losses.len().div_ceil(10)).sum();

    // Re-entry after a winning close: minutes from the last winning close to this opening.
    let mut by_close: Vec<&Trip> = all.clone();
    by_close.sort_by_key(|t| t.closed_ms);
    let mut after_win: BTreeMap<&'static str, Vec<&Trip>> = BTreeMap::new();
    for t in &all {
        let last_win = by_close
            .iter()
            .filter(|w| w.net > 0.0 && w.closed_ms <= t.opened_ms)
            .map(|w| w.closed_ms)
            .max();
        let k = match last_win.map(|c| (t.opened_ms - c) / MIN) {
            Some(m) if m < 15 => "a <15 min",
            Some(m) if m < 30 => "b 15–30 min",
            Some(m) if m < 60 => "c 30–60 min",
            Some(m) if m < 120 => "d 1–2 h",
            _ => "e later or none",
        };
        after_win.entry(k).or_default().push(t);
    }

    // Days: result per local day, and how trades opened after a bad start to the day went.
    let mut days: BTreeMap<i64, f64> = BTreeMap::new();
    for t in &all {
        *days.entry(local_day(t.closed_ms, tz)).or_default() += t.net;
    }
    let mut day_losses: Vec<f64> = days.values().filter(|v| **v < 0.0).map(|v| -v).collect();
    day_losses.sort_by(f64::total_cmp);
    let limit = rules.daily_loss_limit_usd.max(1.0);
    let mut after_day_loss: BTreeMap<&'static str, Vec<&Trip>> = BTreeMap::new();
    for t in &all {
        let day = local_day(t.opened_ms, tz);
        let so_far: f64 = all
            .iter()
            .filter(|o| o.closed_ms <= t.opened_ms && local_day(o.closed_ms, tz) == day)
            .map(|o| o.net)
            .sum();
        let k = if so_far >= 0.0 {
            "a day not down"
        } else if -so_far < limit * 0.5 {
            "b down < half the current limit"
        } else if -so_far < limit {
            "c down half to all of the current limit"
        } else {
            "d down beyond the current limit"
        };
        after_day_loss.entry(k).or_default().push(t);
    }

    // Other positions open in the same direction when this one opened.
    let mut crowd: BTreeMap<&'static str, Vec<&Trip>> = BTreeMap::new();
    for t in &all {
        let n = all
            .iter()
            .filter(|o| {
                !std::ptr::eq(**o, *t)
                    && o.dir == t.dir
                    && o.opened_ms <= t.opened_ms
                    && o.closed_ms > t.opened_ms
            })
            .count();
        let k = match n {
            0 => "0 others",
            1 => "1 other",
            2 => "2 others",
            _ => "3+ others",
        };
        crowd.entry(k).or_default().push(t);
    }
    // What the user wrote: their own tags and the to-plan mark.
    let mut my_tags: BTreeMap<String, Vec<&Trip>> = BTreeMap::new();
    let mut plan: BTreeMap<&'static str, Vec<&Trip>> = BTreeMap::new();
    for (i, (_, t)) in data.trips.iter().enumerate() {
        let n = data.notes[i].as_ref();
        for tag in n.map(|n| n.tags.as_slice()).unwrap_or_default() {
            my_tags.entry(tag.clone()).or_default().push(t);
        }
        let k = match n.and_then(|n| n.plan) {
            Some(true) => "followed",
            Some(false) => "not_followed",
            None => "unmarked",
        };
        plan.entry(k).or_default().push(t);
    }
    let mut tag_rank: Vec<(String, Vec<&Trip>)> = my_tags.into_iter().collect();
    tag_rank.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));
    let my_tags: Vec<(String, Vec<&Trip>)> = tag_rank.into_iter().take(12).collect();
    let longs = all.iter().filter(|t| t.dir == Dir::Long).count();
    let (best_run, worst_run) = streaks(&all);

    json!({
        "trades": summary_json(&all),
        "longs": longs, "shorts": all.len() - longs,
        "first_close_day": days.keys().next().map(|d| sealpilot_core::query::day_string(*d)),
        "trading_days": days.len(),
        "longest_win_streak": best_run, "longest_loss_streak": worst_run,
        "losing_trades_usd": {
            "count": losses.len(),
            "median": round(pct(&losses, 0.5), 1), "p75": round(pct(&losses, 0.75), 1),
            "p90": round(pct(&losses, 0.9), 1), "max": round(losses.last().copied().unwrap_or(0.0), 1),
            "share_of_all_losses_from_worst_10pct": if total_loss > 0.0 { round(worst_tenth / total_loss, 2) } else { 0.0 },
        },
        "losing_days_usd": {
            "count": day_losses.len(),
            "median": round(pct(&day_losses, 0.5), 1), "p90": round(pct(&day_losses, 0.9), 1),
            "max": round(day_losses.last().copied().unwrap_or(0.0), 1),
        },
        "by_hold_time": groups_json(&rows, "hold", tz, 20),
        "by_minutes_since_last_winning_close": bucket_json(after_win),
        "by_day_result_before_opening": bucket_json(after_day_loss),
        "by_same_direction_positions_already_open": bucket_json(crowd),
        "by_instrument_top": groups_json(&rows, "instrument", tz, 15),
        "by_leverage": groups_json(&rows, "leverage", tz, 10),
        "by_rule_broken": groups_json(&rows, "rule", tz, 20),
        "by_my_tag": bucket_owned(my_tags),
        "by_went_to_plan": bucket_json(plan),
    })
}

/// A proposed change, checked against the real settings.
#[derive(Debug, PartialEq)]
pub struct Change {
    pub field: String,
    pub from: Value,
    pub to: Value,
    pub reason: String,
}

fn pointer(field: &str) -> String {
    format!("/{}", field.replace('.', "/"))
}

/// Applies the model's changes to a copy of `rules`, keeping only those that are allowed, have the
/// right type, differ from the current value, and leave the settings valid.
pub fn check(rules: &RuleSettings, proposed: &[Value]) -> (Vec<Change>, Vec<Value>) {
    let mut cur = serde_json::to_value(rules).unwrap_or(Value::Null);
    let mut kept = Vec::new();
    let mut rejected = Vec::new();
    for p in proposed {
        let field = p.get("field").and_then(Value::as_str).unwrap_or("").trim();
        let reason = p
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .chars()
            .take(240)
            .collect::<String>();
        let mut to = p.get("value").cloned().unwrap_or(Value::Null);
        let reject = |why: &str| json!({"field": field, "why": why});
        if !FIELDS.contains(&field) {
            rejected.push(reject("not a field the coach may change"));
            continue;
        }
        let ptr = pointer(field);
        let Some(from) = cur.pointer(&ptr).cloned() else {
            rejected.push(reject("unknown field"));
            continue;
        };
        // Numbers may come as strings; lists are cleaned up.
        if from.is_number() {
            if let Some(s) = to.as_str() {
                to = s
                    .trim()
                    .parse::<f64>()
                    .map(|x| json!(x))
                    .unwrap_or(Value::Null);
            }
            match to.as_f64() {
                Some(x) if x.is_finite() => {
                    to = if field == "max_same_direction" {
                        json!(x.round().max(0.0) as u64)
                    } else {
                        json!(round(x, 2))
                    }
                }
                _ => {
                    rejected.push(reject("not a number"));
                    continue;
                }
            }
        } else if from.is_boolean() {
            if !to.is_boolean() {
                rejected.push(reject("not true or false"));
                continue;
            }
        } else if from.is_array() {
            let Some(list) = to.as_array() else {
                rejected.push(reject("not a list"));
                continue;
            };
            let mut v: Vec<String> = list
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_uppercase())
                .filter(|s| {
                    !s.is_empty() && s.len() <= 20 && s.chars().all(|c| c.is_ascii_alphanumeric())
                })
                .collect();
            v.sort();
            v.dedup();
            v.truncate(50);
            to = json!(v);
        }
        if to == from {
            continue;
        }
        let mut next = cur.clone();
        *next.pointer_mut(&ptr).expect("pointer exists") = to.clone();
        match serde_json::from_value::<RuleSettings>(next.clone()) {
            Ok(r) if r.problems().is_empty() => {
                cur = next;
                kept.push(Change {
                    field: field.to_string(),
                    from,
                    to,
                    reason,
                });
            }
            _ => rejected.push(reject("the value is out of range")),
        }
    }
    (kept, rejected)
}

/// The JSON object in a reply, with or without a ```json fence around it.
fn json_in(text: &str) -> Option<Value> {
    let a = text.find('{')?;
    let b = text.rfind('}')?;
    serde_json::from_str(text.get(a..=b)?).ok()
}

#[derive(Deserialize)]
pub struct SuggestBody {
    #[serde(default)]
    lang: String,
    /// A follow-up from the user ("the loss cap is too tight"), with the proposal it refers to.
    #[serde(default)]
    instruction: String,
    #[serde(default)]
    previous: Option<Value>,
}

pub async fn suggest(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<SuggestBody>,
) -> Result<Json<Value>, ApiError> {
    let off = |e: String| ApiError::new(StatusCode::BAD_REQUEST, e);
    let (set, cfg) = ready(&s, Feature::RuleCoach).await.map_err(off)?;
    if b.instruction.chars().count() > 1000 {
        return Err(off("the request is too long".into()));
    }
    let rules = load_rules(&s).await?;
    let data = Data::load(&s, rules.clone()).await.map_err(|e| {
        tracing::error!("ai rules: {e:#}");
        ApiError::internal()
    })?;
    if data.trips.len() < 10 {
        return Err(off(if b.lang == "zh" {
            "已平仓交易少于 10 笔，还不足以据此定制规则。".into()
        } else {
            "Fewer than 10 closed trades: not enough history to tailor rules yet.".into()
        }));
    }
    let lang = if b.lang == "zh" { "zh" } else { "en" };
    let system = format!(
        "You are SealPilot's risk coach. Using only the facts given, propose rule settings that fit this trader: \
         tight enough to cut the costly tail (the worst losses, losing days, re-entries straight after wins, crowding one direction, \
         holding losers too long), loose enough that normal trades are not flagged all the time. \
         Base every value on the figures and say which figure in the reason. Round to plain numbers (e.g. 80, not 78.6). \
         Typical anchors: the per-trade loss cap near the 75th–90th percentile of losing trades; the daily limit about 2–3 times the per-trade cap and \
         below the worst losing days; a cooldown after wins only if quick re-entries did clearly worse; a hold limit only if long holds did worse; \
         the watchlist only if a few instruments carry the results and others lose. Turn a rule on if the facts show it matters, off only with a clear reason. \
         Propose only fields whose value should change; at most 8 changes. Never suggest which way to trade or predict prices. \
         {RULE_GLOSSARY}\n\
         Fields you may set: {fields}. Use \"enabled.<rule>\" with true/false to switch a rule; watchlist is a list of base assets like [\"BTC\",\"ETH\"].\n\
         Reply with one JSON object only, no other text: \
         {{\"summary\": \"2–3 sentences on this trader's main risk pattern\", \"changes\": [{{\"field\": \"…\", \"value\": …, \"reason\": \"one sentence with the figure\"}}]}}. \
         Write summary and reasons in {lang_name}.",
        fields = FIELDS.join(", "),
        lang_name = if lang == "zh" { "Simplified Chinese (简体中文)" } else { "English" },
    );
    let mut prompt = format!(
        "Current rules: {}\n\nFacts from the trade history (USD, net after fees):\n{}",
        rules_json(&rules),
        facts(&data, &rules)
    );
    let instruction = b.instruction.trim();
    if !instruction.is_empty() {
        prompt.push_str(&format!(
            "\n\nYour previous proposal: {}\n\nThe user replies: \"{}\"\nRevise the proposal accordingly. If they ask for something the facts argue against, \
             still do it if it is valid, and say the risk in the reason.",
            b.previous.clone().unwrap_or(Value::Null),
            instruction.replace('"', "'")
        ));
    }
    let run = Run::new(&s, &set, Feature::RuleCoach).await;
    let r = sealpilot_ai::complete(&s.push_http, &cfg, &system, &prompt, &|| run.gate(), &|u| {
        run.meter(u)
    })
    .await;
    run.finish().await;
    let ans = r.map_err(ai_error)?;
    let v = json_in(&ans.text).ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "the model did not return a proposal: try again",
        )
    })?;
    let proposed = v
        .get("changes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let (changes, rejected) = check(&rules, &proposed);
    Ok(Json(json!({
        "summary": v.get("summary").and_then(Value::as_str).unwrap_or("").trim(),
        "changes": changes.iter().map(|c| json!({"field": c.field, "from": c.from, "to": c.to, "reason": c.reason})).collect::<Vec<_>>(),
        "rejected": rejected,
        "trades": data.trips.len(),
        "model": cfg.model,
        "created_at": now_ms(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_proposed_changes() {
        let r = RuleSettings::default();
        let (kept, rejected) = check(
            &r,
            &[
                json!({"field": "max_loss_usd", "value": "80", "reason": "p75 loss is 78"}),
                json!({"field": "daily_loss_limit_usd", "value": -5, "reason": "x"}),
                json!({"field": "tz_offset_min", "value": 60, "reason": "x"}),
                json!({"field": "enabled.off_list", "value": true, "reason": "SOL lost 400"}),
                json!({"field": "enabled.no_stop", "value": "yes", "reason": "x"}),
                json!({"field": "watchlist", "value": ["btc", "ETH", "eth", "", "a b"], "reason": "x"}),
                json!({"field": "max_hold_hours", "value": 48, "reason": "same as now"}),
                json!({"field": "max_same_direction", "value": 2.4, "reason": "x"}),
            ],
        );
        let fields: Vec<&str> = kept.iter().map(|c| c.field.as_str()).collect();
        assert_eq!(
            fields,
            [
                "max_loss_usd",
                "enabled.off_list",
                "watchlist",
                "max_same_direction"
            ]
        );
        assert_eq!(kept[0].to, json!(80.0));
        assert_eq!(kept[0].from, json!(50.0));
        assert_eq!(kept[2].to, json!(["BTC", "ETH"]));
        assert_eq!(kept[3].to, json!(2));
        let why: Vec<&str> = rejected
            .iter()
            .map(|r| r["field"].as_str().unwrap())
            .collect();
        assert_eq!(
            why,
            ["daily_loss_limit_usd", "tz_offset_min", "enabled.no_stop"]
        );
    }

    fn trip(i: i64, dir: Dir, open_min: i64, hold_min: i64, net: f64) -> Trip {
        let o = 1_765_000_000_000 + open_min * MIN;
        Trip {
            key: format!("k{i}"),
            inst: if i % 3 == 0 {
                "SOL-USDT-SWAP"
            } else {
                "BTC-USDT-SWAP"
            }
            .into(),
            base: if i % 3 == 0 { "SOL" } else { "BTC" }.into(),
            dir,
            opened_ms: o,
            closed_ms: o + hold_min * MIN,
            entry_px: 100.0,
            exit_px: 100.0,
            max_qty: 1.0,
            notional: 100.0,
            gross: net,
            fee: 0.0,
            funding: 0.0,
            net,
            liquidated: false,
            carried: false,
            leverage: Some(10.0),
            facts: None,
        }
    }

    #[test]
    fn facts_from_history() {
        // A win, then a quick re-entry that loses; a long hold that loses big; two longs at once.
        let trips = vec![
            (1, trip(1, Dir::Long, 0, 30, 40.0)),
            (1, trip(2, Dir::Long, 35, 20, -60.0)),
            (1, trip(3, Dir::Short, 200, 3000, -300.0)),
            (1, trip(4, Dir::Long, 5000, 60, 20.0)),
            (1, trip(5, Dir::Long, 5010, 60, -10.0)),
        ];
        let tags = vec![Vec::new(); trips.len()];
        let notes = vec![None; trips.len()];
        let data = Data {
            trips,
            tags,
            notes,
            tz: 0,
        };
        let f = facts(&data, &RuleSettings::default());
        assert_eq!(f["trades"]["trades"], 5);
        assert_eq!(f["losing_trades_usd"]["count"], 3);
        assert_eq!(f["losing_trades_usd"]["max"], 300.0);
        assert_eq!(f["longest_loss_streak"], 2);
        assert_eq!(
            f["by_minutes_since_last_winning_close"]["a <15 min"]["trades"],
            1
        );
        assert_eq!(
            f["by_same_direction_positions_already_open"]["1 other"]["trades"],
            1
        );
        assert!(f["by_instrument_top"].as_array().unwrap().len() == 2);
    }

    #[test]
    fn finds_json_in_reply() {
        let v = json_in("Here:\n```json\n{\"summary\": \"s\", \"changes\": []}\n```").unwrap();
        assert_eq!(v["summary"], "s");
        assert!(json_in("no json").is_none());
    }
}
