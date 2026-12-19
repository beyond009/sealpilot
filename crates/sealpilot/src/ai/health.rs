//! iPhone Health: a Shortcut on the user's phone sends last night's sleep, heart rate variability,
//! resting heart rate and steps to `POST /hook/health` each morning.
//!
//! The hook is reachable without a login, so it takes its own token (only a hash is stored, compared
//! in constant time), a small body, at most 30 sends an hour, and only numbers in sane ranges. A day
//! is upserted, never appended. The figures are never logged; they reach a model only through the
//! state-of-mind feature, with the user's switch on.
//!
//! Shortcuts sends values in many shapes depending on the phone's language: `7.4`, `"7 hr 23 min"`,
//! `"7小时23分钟"`, `"443 min"`, a list of sample durations, or a list joined by new lines. All are
//! read here; anything that is not a number in range is reported back and dropped.

use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use sealpilot_core::history::local_day;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// Largest body the hook accepts.
pub const BODY_LIMIT: usize = 64 * 1024;
const PER_HOUR: usize = 30;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct HealthSettings {
    token_hash: Option<String>,
    token_created_at: Option<i64>,
    last_at: Option<i64>,
    /// What the last send carried and how it was read, for the settings page (never logged).
    last_raw: Option<String>,
    last_parsed: Option<Value>,
}

async fn settings(s: &AppState) -> HealthSettings {
    let v: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'health'")
        .fetch_optional(&s.db)
        .await
        .ok()
        .flatten();
    v.and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

async fn store(s: &AppState, h: &HealthSettings) -> Result<(), ApiError> {
    sqlx::query("INSERT INTO settings (key, value) VALUES ('health', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(serde_json::to_string(h).map_err(|_| ApiError::internal())?)
        .execute(&s.db)
        .await?;
    Ok(())
}

fn hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct HealthDay {
    pub day: i64,
    pub ts: i64,
    pub sleep_min: Option<f64>,
    pub hrv_ms: Option<f64>,
    pub resting_hr: Option<f64>,
    pub steps: Option<f64>,
}

/// day, ts, sleep_min, hrv_ms, resting_hr, steps
type DayRow = (i64, i64, Option<f64>, Option<f64>, Option<f64>, Option<f64>);

pub async fn load(s: &AppState, limit: i64) -> anyhow::Result<Vec<HealthDay>> {
    let rows: Vec<DayRow> =
        sqlx::query_as(
            "SELECT day, ts, sleep_min, hrv_ms, resting_hr, steps FROM health_days ORDER BY day DESC LIMIT ?",
        )
        .bind(limit)
        .fetch_all(&s.db)
        .await?;
    Ok(rows
        .into_iter()
        .map(
            |(day, ts, sleep_min, hrv_ms, resting_hr, steps)| HealthDay {
                day,
                ts,
                sleep_min,
                hrv_ms,
                resting_hr,
                steps,
            },
        )
        .collect())
}

// ---------- reading what Shortcuts sends ----------

/// The pieces of a value: list items, or the lines of a text.
fn pieces(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.iter().flat_map(pieces).collect(),
        Value::String(s) if s.contains('\n') => s
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| Value::String(l.to_string()))
            .collect(),
        Value::Null => Vec::new(),
        other => vec![other.clone()],
    }
}

/// "8,412" or "12,345,678": commas between groups of three digits.
fn thousands(s: &str) -> bool {
    let b = s.as_bytes();
    let commas: Vec<usize> = (0..b.len()).filter(|&i| b[i] == b',').collect();
    !commas.is_empty()
        && commas.iter().all(|&i| {
            i > 0
                && b[i - 1].is_ascii_digit()
                && b.len() >= i + 4
                && b[i + 1..i + 4].iter().all(u8::is_ascii_digit)
                && b.get(i + 4).is_none_or(|c| !c.is_ascii_digit())
        })
}

/// Numbers in a text with the word after each: "7 hr 23 min" → [(7, "hr"), (23, "min")]. A comma
/// is a decimal point when there is no dot ("45,2").
fn numbers(s: &str) -> Vec<(f64, String)> {
    let s = if s.contains('.') || thousands(s) {
        s.replace(',', "")
    } else {
        s.replace(',', ".")
    };
    let mut out = Vec::new();
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        if cs[i].is_ascii_digit()
            || (cs[i] == '.' && cs.get(i + 1).is_some_and(|c| c.is_ascii_digit()))
        {
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_digit() || cs[i] == '.') {
                i += 1;
            }
            let n: f64 = cs[start..i]
                .iter()
                .collect::<String>()
                .parse()
                .unwrap_or(f64::NAN);
            while i < cs.len() && cs[i] == ' ' {
                i += 1;
            }
            let ustart = i;
            while i < cs.len() && !cs[i].is_ascii_digit() && cs[i] != ' ' && cs[i] != '.' {
                i += 1;
            }
            out.push((n, cs[ustart..i].iter().collect::<String>().to_lowercase()));
        } else {
            i += 1;
        }
    }
    out.retain(|(n, _)| n.is_finite());
    out
}

/// Minutes in one value. A bare number up to 24 is hours, up to 1440 minutes, above that seconds.
fn minutes_of(v: &Value) -> Option<f64> {
    let bare = |n: f64| {
        if n <= 24.0 {
            n * 60.0
        } else if n <= 1440.0 {
            n
        } else {
            n / 60.0
        }
    };
    match v {
        Value::Number(n) => n.as_f64().map(bare),
        Value::String(s) => {
            // "7:23" or "7:23:10"
            let t = s.trim();
            if let Some((h, rest)) = t.split_once(':') {
                let m = rest.split(':').next().unwrap_or("0");
                if let (Ok(h), Ok(m)) = (h.trim().parse::<f64>(), m.trim().parse::<f64>()) {
                    return Some(h * 60.0 + m);
                }
            }
            let ns = numbers(t);
            if ns.is_empty() {
                return None;
            }
            if ns.len() == 1 && ns[0].1.is_empty() {
                return Some(bare(ns[0].0));
            }
            let mut total = 0.0;
            for (n, u) in ns {
                let f = if u.starts_with('h') || u.starts_with("小时") || u.starts_with('时') {
                    60.0
                } else if u.starts_with('s') || u.starts_with('秒') {
                    1.0 / 60.0
                } else if u.starts_with('d') || u.starts_with('天') {
                    1440.0
                } else {
                    // min, m, 分钟, 分, or no unit after an hour figure
                    1.0
                };
                total += n * f;
            }
            Some(total)
        }
        _ => None,
    }
}

fn number_of(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => numbers(s).first().map(|x| x.0),
        _ => None,
    }
}

/// Sum (sleep, steps) or average (heart figures) of a field over its pieces.
fn read(v: &Value, f: fn(&Value) -> Option<f64>, average: bool) -> Option<f64> {
    let xs: Vec<f64> = pieces(v).iter().filter_map(f).collect();
    if xs.is_empty() {
        return None;
    }
    let sum: f64 = xs.iter().sum();
    Some(if average { sum / xs.len() as f64 } else { sum })
}

fn field<'a>(o: &'a serde_json::Map<String, Value>, names: &[&str]) -> Option<&'a Value> {
    names.iter().find_map(|n| {
        o.iter()
            .find(|(k, _)| k.trim().eq_ignore_ascii_case(n))
            .map(|(_, v)| v)
    })
}

/// What a send carries, read and range-checked: the figures kept and the ones dropped (with why).
pub fn parse(body: &Value) -> (HealthDay, Option<String>, Vec<String>) {
    let mut d = HealthDay::default();
    let mut dropped = Vec::new();
    let Some(o) = body.as_object() else {
        return (d, None, vec!["the body must be a JSON object".into()]);
    };
    let mut keep =
        |name: &str, v: Option<f64>, lo: f64, hi: f64, slot: &mut Option<f64>, digits: i32| {
            if let Some(x) = v {
                if x.is_finite() && (lo..=hi).contains(&x) {
                    let p = 10f64.powi(digits);
                    *slot = Some((x * p).round() / p);
                } else {
                    dropped.push(format!("{name}: out of range"));
                }
            }
        };
    let sleep = field(o, &["sleep_min"])
        .and_then(|v| read(v, number_of, false))
        .or_else(|| {
            field(o, &["sleep", "sleep_hours", "睡眠"]).and_then(|v| read(v, minutes_of, false))
        });
    keep("sleep", sleep, 0.0, 1440.0, &mut d.sleep_min, 0);
    let hrv = field(o, &["hrv", "hrv_ms", "心率变异性"]).and_then(|v| read(v, number_of, true));
    keep("hrv", hrv, 5.0, 300.0, &mut d.hrv_ms, 1);
    let rhr = field(o, &["resting_hr", "rhr", "静息心率"]).and_then(|v| read(v, number_of, true));
    keep("resting_hr", rhr, 25.0, 200.0, &mut d.resting_hr, 1);
    let steps = field(o, &["steps", "步数"]).and_then(|v| read(v, number_of, false));
    keep("steps", steps, 0.0, 200_000.0, &mut d.steps, 0);
    for (k, _) in o {
        let k = k.trim().to_lowercase();
        if ![
            "sleep",
            "sleep_min",
            "sleep_hours",
            "睡眠",
            "hrv",
            "hrv_ms",
            "心率变异性",
            "resting_hr",
            "rhr",
            "静息心率",
            "steps",
            "步数",
            "date",
        ]
        .contains(&k.as_str())
        {
            dropped.push(format!("{k}: unknown field"));
        }
    }
    let date = field(o, &["date"])
        .and_then(Value::as_str)
        .map(|s| s.trim().chars().take(10).collect::<String>());
    (d, date, dropped)
}

// ---------- the hook ----------

fn deny(status: StatusCode, msg: &str) -> (StatusCode, Json<Value>) {
    (status, Json(json!({"ok": false, "error": msg})))
}

fn sends_allowed(now: i64) -> bool {
    static SENDS: std::sync::Mutex<Vec<i64>> = std::sync::Mutex::new(Vec::new());
    let mut v = SENDS.lock().expect("health send lock");
    v.retain(|t| now - t < 3_600_000);
    if v.len() >= PER_HOUR {
        return false;
    }
    v.push(now);
    true
}

pub async fn hook(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    body: String,
) -> (StatusCode, Json<Value>) {
    receive(&s, &headers, None, &body).await
}

pub async fn hook_with_token(
    State(s): State<Arc<AppState>>,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: String,
) -> (StatusCode, Json<Value>) {
    receive(&s, &headers, Some(&token), &body).await
}

async fn receive(
    s: &AppState,
    headers: &HeaderMap,
    path_token: Option<&str>,
    body: &str,
) -> (StatusCode, Json<Value>) {
    let now = now_ms();
    if !sends_allowed(now) {
        return deny(StatusCode::TOO_MANY_REQUESTS, "too many sends this hour");
    }
    let mut h = settings(s).await;
    let Some(want) = h.token_hash.clone() else {
        return deny(
            StatusCode::UNAUTHORIZED,
            "iPhone Health is not set up in SealPilot",
        );
    };
    let given = path_token.map(str::to_string).or_else(|| {
        headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| {
                v.strip_prefix("Bearer ")
                    .or_else(|| v.strip_prefix("bearer "))
            })
            .map(|t| t.trim().to_string())
    });
    if !given.is_some_and(|t| same(&hash(&t), &want)) {
        return deny(StatusCode::UNAUTHORIZED, "missing or wrong token");
    }
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return deny(StatusCode::BAD_REQUEST, "the body must be JSON");
    };
    let (d, date, dropped) = parse(&v);
    let tz = crate::api::load_rules(s)
        .await
        .map(|r| r.tz_offset_min)
        .unwrap_or(0);
    let day = match date {
        Some(ds) => match chrono::NaiveDate::parse_from_str(&ds, "%Y-%m-%d") {
            Ok(nd) => nd
                .signed_duration_since(chrono::NaiveDate::default())
                .num_days(),
            Err(_) => return deny(StatusCode::BAD_REQUEST, "date must be YYYY-MM-DD"),
        },
        // Last night's sleep belongs to the trading day it is sent on.
        None => local_day(now, tz),
    };
    let today = local_day(now, tz);
    if day > today || day < today - 31 {
        return deny(
            StatusCode::BAD_REQUEST,
            "date must be within the last 31 days",
        );
    }
    let parsed = json!({"day": day_string(day), "sleep_min": d.sleep_min, "hrv_ms": d.hrv_ms,
        "resting_hr": d.resting_hr, "steps": d.steps, "dropped": dropped});
    let any =
        d.sleep_min.is_some() || d.hrv_ms.is_some() || d.resting_hr.is_some() || d.steps.is_some();
    if any {
        let r = sqlx::query(
            "INSERT INTO health_days (day, ts, sleep_min, hrv_ms, resting_hr, steps) VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT (day) DO UPDATE SET ts = excluded.ts, \
             sleep_min = COALESCE(excluded.sleep_min, sleep_min), hrv_ms = COALESCE(excluded.hrv_ms, hrv_ms), \
             resting_hr = COALESCE(excluded.resting_hr, resting_hr), steps = COALESCE(excluded.steps, steps)",
        )
        .bind(day)
        .bind(now)
        .bind(d.sleep_min)
        .bind(d.hrv_ms)
        .bind(d.resting_hr)
        .bind(d.steps)
        .execute(&s.db)
        .await;
        if r.is_err() {
            return deny(
                StatusCode::INTERNAL_SERVER_ERROR,
                "could not store the figures",
            );
        }
    }
    h.last_at = Some(now);
    h.last_raw = Some(body.chars().take(2000).collect());
    h.last_parsed = Some(parsed.clone());
    let _ = store(s, &h).await;
    if !any {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "no figure could be read", "parsed": parsed})),
        );
    }
    (StatusCode::OK, Json(json!({"ok": true, "parsed": parsed})))
}

pub fn day_string(day: i64) -> String {
    (chrono::NaiveDate::default() + chrono::Duration::days(day))
        .format("%Y-%m-%d")
        .to_string()
}

// ---------- settings endpoints ----------

/// GET /api/health: whether it is set up, the last send, and the recent days.
pub async fn get(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let h = settings(&s).await;
    let days = load(&s, 30).await.map_err(|_| ApiError::internal())?;
    let days: Vec<Value> = days
        .iter()
        .map(|d| {
            let mut v = json!(d);
            v["date"] = json!(day_string(d.day));
            v
        })
        .collect();
    Ok(Json(json!({
        "token_set": h.token_hash.is_some(),
        "token_created_at": h.token_created_at,
        "last_at": h.last_at,
        "last_raw": h.last_raw,
        "last_parsed": h.last_parsed,
        "days": days,
        "app_url": crate::journal::app_url(&s).await,
    })))
}

/// POST /api/health/token: a new token, replacing any old one. Shown once.
pub async fn new_token(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let token = format!("sph_{}", crate::auth::random_token());
    let mut h = settings(&s).await;
    h.token_hash = Some(hash(&token));
    h.token_created_at = Some(now_ms());
    store(&s, &h).await?;
    Ok(Json(json!({"token": token})))
}

/// DELETE /api/health/token: stop accepting sends. `?data=1` also deletes the stored figures.
pub async fn delete_token(
    _: Authed,
    State(s): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let mut h = settings(&s).await;
    h.token_hash = None;
    h.token_created_at = None;
    h.last_raw = None;
    h.last_parsed = None;
    store(&s, &h).await?;
    if q.get("data").is_some_and(|v| v == "1") {
        sqlx::query("DELETE FROM health_days")
            .execute(&s.db)
            .await?;
    }
    Ok(Json(json!({"ok": true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_shortcuts_sends() {
        let m = |v: Value| minutes_of(&v).map(|x| x.round());
        assert_eq!(m(json!(7.5)), Some(450.0));
        assert_eq!(m(json!(443)), Some(443.0));
        assert_eq!(m(json!(26580)), Some(443.0), "seconds");
        assert_eq!(m(json!("7 hr 23 min")), Some(443.0));
        assert_eq!(m(json!("7小时23分钟")), Some(443.0));
        assert_eq!(m(json!("7:23")), Some(443.0));
        assert_eq!(m(json!("443 min")), Some(443.0));
        assert_eq!(m(json!("7,5")), Some(450.0), "decimal comma");

        let (d, date, dropped) = parse(&json!({
            "Sleep": "1 hr 30 min\n2 hr\n3 hr 53 min",
            "hrv": ["41 ms", "47 ms"],
            "resting_hr": "58 count/min",
            "steps": "8,412",
            "date": "2026-12-18",
        }));
        assert_eq!(d.sleep_min, Some(443.0));
        assert_eq!(d.hrv_ms, Some(44.0));
        assert_eq!(d.resting_hr, Some(58.0));
        assert_eq!(d.steps, Some(8412.0));
        assert_eq!(date.as_deref(), Some("2026-12-18"));
        assert!(dropped.is_empty(), "{dropped:?}");

        let (d, _, dropped) =
            parse(&json!({"sleep": "30 hr", "hrv": 900, "resting_hr": "fast", "mood": 3}));
        assert_eq!(d, HealthDay::default());
        assert_eq!(dropped.len(), 3, "{dropped:?}");
        assert!(parse(&json!([1, 2])).2[0].contains("JSON object"));
    }
}
