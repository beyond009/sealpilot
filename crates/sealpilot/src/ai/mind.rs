//! State of mind: a daily check-in (mood, sleep, stress, the user's own emotion tags, a note) and
//! how trading went on days in each state. Also the "calm down" chat's prompt and today's facts.
//!
//! The figures are SealPilot's own. The model sees check-ins only through the `my_state` tool, the
//! calm-down chat, or MCP, and only when the user turned the feature on.

use super::health::HealthDay;
use super::tools::{round, Data};
use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use sealpilot_core::history::local_day;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Emotion tags offered by default; the user may add their own.
pub const PRESET_TAGS: &[&str] = &[
    "fomo",
    "revenge",
    "bored",
    "tired",
    "overconfident",
    "anxious",
    "calm",
    "focused",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Checkin {
    #[serde(default)]
    pub day: i64,
    #[serde(default)]
    pub ts: i64,
    pub mood: i64,
    pub sleep: i64,
    pub stress: i64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub note: String,
}

impl Checkin {
    fn problems(&self) -> Vec<&'static str> {
        let mut p = Vec::new();
        for (v, msg) in [
            (self.mood, "mood must be 1 to 5"),
            (self.sleep, "sleep must be 1 to 5"),
            (self.stress, "stress must be 1 to 5"),
        ] {
            if !(1..=5).contains(&v) {
                p.push(msg);
            }
        }
        if self.tags.len() > 12 || self.tags.iter().any(|t| t.chars().count() > 24) {
            p.push("at most 12 tags of up to 24 characters");
        }
        if self.note.chars().count() > 1000 {
            p.push("the note is at most 1000 characters");
        }
        p
    }
}

pub async fn load(s: &AppState, limit: i64) -> anyhow::Result<Vec<Checkin>> {
    let rows: Vec<(i64, i64, i64, i64, i64, String, String)> = sqlx::query_as(
        "SELECT day, ts, mood, sleep, stress, tags, note FROM mind_checkins ORDER BY day DESC LIMIT ?",
    )
    .bind(limit)
    .fetch_all(&s.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(day, ts, mood, sleep, stress, tags, note)| Checkin {
            day,
            ts,
            mood,
            sleep,
            stress,
            tags: serde_json::from_str(&tags).unwrap_or_default(),
            note,
        })
        .collect())
}

fn level(v: i64, low: &'static str, mid: &'static str, high: &'static str) -> &'static str {
    match v {
        ..=2 => low,
        3 => mid,
        _ => high,
    }
}

/// How the days in each state went: per group of check-in days, the days, the average result per
/// day, trades per day and the share of trades that broke a rule. Days are local; a day counts the
/// trades opened on it.
pub fn insights(data: &Data, checkins: &[Checkin], health: &[HealthDay]) -> Value {
    #[derive(Default)]
    struct Day {
        net: f64,
        trades: usize,
        broke: usize,
    }
    let mut days: BTreeMap<i64, Day> = BTreeMap::new();
    for (i, (_, t)) in data.trips.iter().enumerate() {
        let d = days.entry(local_day(t.opened_ms, data.tz)).or_default();
        d.net += t.net;
        d.trades += 1;
        if !data.tags[i].is_empty() {
            d.broke += 1;
        }
    }
    let mut groups: BTreeMap<(String, String), Vec<&Day>> = BTreeMap::new();
    let empty = Day::default();
    for c in checkins {
        let d = days.get(&c.day).unwrap_or(&empty);
        let mut add = |by: &str, k: &str| {
            groups
                .entry((by.to_string(), k.to_string()))
                .or_default()
                .push(d);
        };
        add(
            "sleep",
            level(c.sleep, "poor (1-2)", "ok (3)", "good (4-5)"),
        );
        add(
            "stress",
            level(c.stress, "low (1-2)", "medium (3)", "high (4-5)"),
        );
        add("mood", level(c.mood, "low (1-2)", "ok (3)", "good (4-5)"));
        for t in &c.tags {
            add("tag", t);
        }
    }
    // iPhone Health: hours slept, and HRV / resting heart rate against the user's own median
    // (a personal baseline needs at least 7 days).
    let median = |xs: Vec<f64>| -> Option<f64> {
        let mut xs: Vec<f64> = xs.into_iter().filter(|x| x.is_finite()).collect();
        if xs.len() < 7 {
            return None;
        }
        xs.sort_by(f64::total_cmp);
        Some(xs[xs.len() / 2])
    };
    let hrv_mid = median(health.iter().filter_map(|h| h.hrv_ms).collect());
    let rhr_mid = median(health.iter().filter_map(|h| h.resting_hr).collect());
    for h in health {
        let d = days.get(&h.day).unwrap_or(&empty);
        let mut add = |by: &str, k: &str| {
            groups
                .entry((by.to_string(), k.to_string()))
                .or_default()
                .push(d);
        };
        if let Some(m) = h.sleep_min {
            add(
                "sleep_hours",
                if m < 360.0 {
                    "under 6 h"
                } else if m < 420.0 {
                    "6-7 h"
                } else {
                    "7 h or more"
                },
            );
        }
        if let (Some(x), Some(mid)) = (h.hrv_ms, hrv_mid) {
            add(
                "hrv",
                if x < mid * 0.85 {
                    "low (below 85% of usual)"
                } else if x > mid * 1.15 {
                    "high (above 115% of usual)"
                } else {
                    "usual"
                },
            );
        }
        if let (Some(x), Some(mid)) = (h.resting_hr, rhr_mid) {
            add(
                "resting_hr",
                if x > mid * 1.05 {
                    "raised (5%+ above usual)"
                } else {
                    "usual"
                },
            );
        }
    }
    let all: Vec<&Day> = checkins
        .iter()
        .map(|c| days.get(&c.day).unwrap_or(&empty))
        .collect();
    let stat = |v: &[&Day]| {
        let n = v.len().max(1) as f64;
        let trades: usize = v.iter().map(|d| d.trades).sum();
        let broke: usize = v.iter().map(|d| d.broke).sum();
        json!({
            "days": v.len(),
            "avg_net_per_day": round(v.iter().map(|d| d.net).sum::<f64>() / n, 2),
            "trades_per_day": round(trades as f64 / n, 1),
            "rule_break_share": if trades > 0 { round(broke as f64 / trades as f64, 2) } else { 0.0 },
            "enough": v.len() >= 3,
        })
    };
    let groups: Vec<Value> = groups
        .iter()
        .map(|((by, k), v)| {
            let mut g = stat(v);
            g["by"] = json!(by);
            g["group"] = json!(k);
            g
        })
        .collect();
    json!({"checkin_days": checkins.len(), "health_days": health.len(), "all_checkin_days": stat(&all),
        "usual_hrv_ms": hrv_mid, "usual_resting_hr": rhr_mid, "groups": groups})
}

/// What happened today so far, for the calm-down chat: closed results in order, the losing streak
/// running now, rules broken today and the check-in.
pub fn today(
    data: &Data,
    checkin: Option<&Checkin>,
    health: Option<&HealthDay>,
    now: i64,
) -> Value {
    let tz = data.tz;
    let day = local_day(now, tz);
    let mut closed: Vec<(i64, f64, &[&str])> = data
        .trips
        .iter()
        .enumerate()
        .filter(|(_, (_, t))| local_day(t.closed_ms, tz) == day)
        .map(|(i, (_, t))| (t.closed_ms, t.net, data.tags[i].as_slice()))
        .collect();
    closed.sort_by_key(|c| c.0);
    let mut all: Vec<(i64, f64)> = data
        .trips
        .iter()
        .map(|(_, t)| (t.closed_ms, t.net))
        .collect();
    all.sort_by_key(|c| c.0);
    let losing_streak = all.iter().rev().take_while(|c| c.1 < 0.0).count();
    let mut broken: BTreeMap<&str, usize> = BTreeMap::new();
    for c in &closed {
        for r in c.2 {
            *broken.entry(r).or_default() += 1;
        }
    }
    json!({
        "closed_today": closed.len(),
        "net_today": round(closed.iter().map(|c| c.1).sum::<f64>(), 2),
        "results_today_in_order": closed.iter().map(|c| round(c.1, 2)).collect::<Vec<_>>(),
        "losing_streak_now": losing_streak,
        "rules_broken_today": broken,
        "checkin_today": checkin.filter(|c| c.day == day),
        "health_today": health.filter(|h| h.day == day),
    })
}

pub const CALM_PROMPT: &str = "You are SealPilot's calm-down coach. The user trades crypto perpetual futures and opened this chat because \
the trading day is getting to them: a loss, a losing streak, the urge to win it back, a liquidation, or just a bad state of mind.\n\
Your job is to help them pause, notice what they feel, and decide calmly what to do next, using their own history as evidence.\n\
Style: warm, plain and short (a few short paragraphs at most). Speak like a steady friend who knows trading, not a textbook. \
Acknowledge the feeling first, without judging. Ask at most one question at a time. No lectures, no clichés, no lists of ten tips.\n\
What helps: name the emotion; a few slow breaths or a 10-minute break away from the screen; separating the last result from the \
next decision; reminding them of their own rules and what they wrote on similar days; concrete safe steps (stop for today, close the \
app, cut size, write a note). Use the tools to look up their own figures, e.g. how they did after a losing streak, or on days \
like this one, and quote them briefly. Never invent figures.\n\
Never encourage a trade to win losses back. Never predict prices or suggest what to buy, sell, hold or close. You are not a \
therapist and do not diagnose.\n\
Safety comes first. If the user mentions harming themselves, suicide, not wanting to live, or that losses threaten their basic \
living (rent, food, debts they cannot pay, money they borrowed or hid from family), respond with care and take it seriously: \
tell them to stop trading now, to reach out to someone they trust today, and give help lines: in mainland China the 12356 \
psychological assistance hotline, or 120 / 110 in an emergency; elsewhere the local emergency number or a crisis line. \
If what they describe sounds like gambling-like loss of control, say so gently and suggest a longer break and professional help.";

#[derive(Deserialize)]
pub struct CheckinBody {
    #[serde(flatten)]
    c: Checkin,
}

fn bad(problems: Vec<&'static str>) -> ApiError {
    ApiError::with_details(
        StatusCode::BAD_REQUEST,
        problems.join("; "),
        json!({"problems": problems}),
    )
}

/// GET /api/mind: today's check-in, the recent ones and how the days went in each state.
pub async fn get(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let rules = crate::api::load_rules(&s).await?;
    let checkins = load(&s, 120).await.map_err(|e| {
        tracing::warn!("mind check-ins: {e}");
        ApiError::internal()
    })?;
    let data = Data::load(&s, rules.clone()).await.map_err(|e| {
        tracing::warn!("mind data: {e}");
        ApiError::internal()
    })?;
    let health = super::health::load(&s, 120).await.map_err(|e| {
        tracing::warn!("health days: {e}");
        ApiError::internal()
    })?;
    let day = local_day(now_ms(), rules.tz_offset_min);
    Ok(Json(json!({
        "today": checkins.iter().find(|c| c.day == day),
        "health_today": health.iter().find(|h| h.day == day),
        "recent": checkins.iter().take(30).collect::<Vec<_>>(),
        "insights": insights(&data, &checkins, &health),
        "today_facts": today(&data, None, None, now_ms()),
        "preset_tags": PRESET_TAGS,
    })))
}

/// PUT /api/mind/checkin: today's check-in (replaces an earlier one from today).
pub async fn put_checkin(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<CheckinBody>,
) -> Result<Json<Checkin>, ApiError> {
    let mut c = b.c;
    c.tags = c
        .tags
        .iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .fold(Vec::new(), |mut v, t| {
            if !v.contains(&t) {
                v.push(t);
            }
            v
        });
    c.note = c.note.trim().to_string();
    let p = c.problems();
    if !p.is_empty() {
        return Err(bad(p));
    }
    let rules = crate::api::load_rules(&s).await?;
    c.ts = now_ms();
    c.day = local_day(c.ts, rules.tz_offset_min);
    sqlx::query(
        "INSERT INTO mind_checkins (day, ts, mood, sleep, stress, tags, note) VALUES (?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (day) DO UPDATE SET ts = excluded.ts, mood = excluded.mood, sleep = excluded.sleep, \
         stress = excluded.stress, tags = excluded.tags, note = excluded.note",
    )
    .bind(c.day)
    .bind(c.ts)
    .bind(c.mood)
    .bind(c.sleep)
    .bind(c.stress)
    .bind(serde_json::to_string(&c.tags).unwrap_or_else(|_| "[]".into()))
    .bind(&c.note)
    .execute(&s.db)
    .await?;
    Ok(Json(c))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealpilot_core::{Dir, Trip};

    const DAY: i64 = 86_400_000;

    fn trip(day: i64, net: f64) -> Trip {
        let o = day * DAY + 3_600_000;
        Trip {
            key: format!("k{day}{net}"),
            inst: "BTC-USDT-SWAP".into(),
            base: "BTC".into(),
            dir: Dir::Long,
            opened_ms: o,
            closed_ms: o + 600_000,
            entry_px: 1.0,
            exit_px: 1.0,
            max_qty: 1.0,
            notional: 1.0,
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

    fn checkin(day: i64, sleep: i64, tags: &[&str]) -> Checkin {
        Checkin {
            day,
            ts: day * DAY,
            mood: 3,
            sleep,
            stress: 3,
            tags: tags.iter().map(|t| t.to_string()).collect(),
            note: String::new(),
        }
    }

    #[test]
    fn days_by_state() {
        // Poorly slept days lose and break rules; well slept days win.
        let mut trips = Vec::new();
        let mut tags = Vec::new();
        for d in 0..3 {
            trips.push((1, trip(d, -100.0)));
            tags.push(vec!["loss_cap"]);
            trips.push((1, trip(d, -50.0)));
            tags.push(vec![]);
        }
        for d in 3..6 {
            trips.push((1, trip(d, 80.0)));
            tags.push(vec![]);
        }
        let n = trips.len();
        let data = Data {
            trips,
            tags,
            notes: vec![None; n],
            tz: 0,
        };
        let cs: Vec<Checkin> = (0..3)
            .map(|d| checkin(d, 1, &["tired"]))
            .chain((3..6).map(|d| checkin(d, 5, &[])))
            .collect();
        let v = insights(&data, &cs, &[]);
        let g = |by: &str, k: &str| {
            v["groups"]
                .as_array()
                .unwrap()
                .iter()
                .find(|g| g["by"] == by && g["group"] == k)
                .cloned()
                .unwrap()
        };
        let poor = g("sleep", "poor (1-2)");
        assert_eq!(poor["days"], 3);
        assert_eq!(poor["avg_net_per_day"], -150.0);
        assert_eq!(poor["trades_per_day"], 2.0);
        assert_eq!(poor["rule_break_share"], 0.5);
        assert_eq!(poor["enough"], true);
        assert_eq!(g("sleep", "good (4-5)")["avg_net_per_day"], 80.0);
        assert_eq!(g("tag", "tired")["days"], 3);

        let t = today(&data, cs.last(), None, 2 * DAY + 7_200_000);
        assert_eq!(t["closed_today"], 2);
        assert_eq!(t["net_today"], -150.0);
        assert_eq!(t["rules_broken_today"]["loss_cap"], 1);
        assert_eq!(
            t["checkin_today"],
            Value::Null,
            "the check-in is from another day"
        );
    }

    #[test]
    fn checks_a_checkin() {
        let mut c = checkin(0, 3, &[]);
        assert!(c.problems().is_empty());
        c.mood = 0;
        c.stress = 6;
        assert_eq!(c.problems().len(), 2);
    }
}
