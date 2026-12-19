//! AI features: settings, the sealed API key, usage accounting, and the endpoints.
//!
//! Everything is off until the user turns it on, feature by feature. What goes to the model is the trade data a
//! feature needs (instruments, times, prices, sizes, results, rule tags). Never sent: exchange keys, account
//! labels, channel settings, the model key itself (except to the configured service, in a header).

pub(crate) mod coach;
pub(crate) mod features;
pub(crate) mod health;
pub(crate) mod mind;
pub(crate) mod precedent;
pub(crate) mod tools;

pub use features::{
    alert_advice, ask, ask_stream, report_note, review_get, review_post, weekly, weekly_due,
};
pub use tools::trade_fills;

use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use sealpilot_ai::{AiError, Config, Protocol, Usage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiSettings {
    /// Master switch: off means no request ever leaves the server.
    pub enabled: bool,
    /// The provider picked in the form (only a hint for the UI).
    pub preset: String,
    pub protocol: Protocol,
    pub base_url: String,
    pub model: String,
    /// Output cap per request; 0 = the service's default (the Anthropic protocol then uses 8192).
    pub max_tokens: u32,
    pub features: Features,
    /// Day of the weekly review: 1 = Monday … 7 = Sunday; sent at the daily report time.
    pub weekly_day: u8,
    /// Model requests per day across all features; 0 = no limit.
    pub daily_limit: u32,
    /// Alert advice per hour at most; alerts beyond it go out without advice.
    pub alert_hourly_limit: u32,
    pub timeout_s: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Features {
    pub ask: bool,
    pub trade_review: bool,
    pub daily_note: bool,
    pub weekly_review: bool,
    pub alert_advice: bool,
    /// Suggest rule settings from the history, on request.
    pub rule_coach: bool,
    /// When a position opens, how the most similar past trades went ("前车之鉴").
    pub precedent: bool,
    /// Daily state check-in, how days in each state went, and the calm-down chat.
    pub mind: bool,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            preset: "deepseek".into(),
            protocol: Protocol::OpenAi,
            base_url: "https://api.deepseek.com".into(),
            model: "deepseek-chat".into(),
            max_tokens: 0,
            features: Features::default(),
            weekly_day: 7,
            daily_limit: 200,
            alert_hourly_limit: 10,
            timeout_s: 90,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    Ask,
    TradeReview,
    DailyNote,
    WeeklyReview,
    AlertAdvice,
    RuleCoach,
    Precedent,
    Mind,
    Test,
    /// Requests from plugins through the kernel's LLM gateway (needs only the master switch; each plugin asks
    /// for `llm:use` in its manifest).
    Plugins,
}

impl Feature {
    fn name(self) -> &'static str {
        match self {
            Feature::Ask => "ask",
            Feature::TradeReview => "trade_review",
            Feature::DailyNote => "daily_note",
            Feature::WeeklyReview => "weekly_review",
            Feature::AlertAdvice => "alert_advice",
            Feature::RuleCoach => "rule_coach",
            Feature::Precedent => "precedent",
            Feature::Mind => "mind",
            Feature::Test => "test",
            Feature::Plugins => "plugins",
        }
    }
}

impl AiSettings {
    pub fn on(&self, f: Feature) -> bool {
        self.enabled
            && match f {
                Feature::Ask => self.features.ask,
                Feature::TradeReview => self.features.trade_review,
                Feature::DailyNote => self.features.daily_note,
                Feature::WeeklyReview => self.features.weekly_review,
                Feature::AlertAdvice => self.features.alert_advice,
                Feature::RuleCoach => self.features.rule_coach,
                Feature::Precedent => self.features.precedent,
                Feature::Mind => self.features.mind,
                Feature::Test | Feature::Plugins => true,
            }
    }

    pub fn problems(&self) -> Vec<&'static str> {
        let mut p = Vec::new();
        if origin(&self.base_url).is_none() {
            p.push(BAD_URL);
        }
        if self.model.trim().is_empty() {
            p.push("model is required");
        }
        if !(1..=7).contains(&self.weekly_day) {
            p.push("weekly_day must be 1 to 7");
        }
        if !(10..=600).contains(&self.timeout_s) {
            p.push("timeout_s must be 10 to 600");
        }
        if self.max_tokens > 200_000 {
            p.push("max_tokens must be at most 200000");
        }
        p
    }
}

const BAD_URL: &str = "base_url must be an https:// address of a model service on the internet";

/// Local and private addresses are refused: no local models, and the server never calls into its own network.
#[cfg(test)]
pub static ALLOW_LOCAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn allow_local() -> bool {
    #[cfg(test)]
    return ALLOW_LOCAL.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(test))]
    false
}

fn public_host(u: &reqwest::Url) -> bool {
    use std::net::IpAddr;
    let Some(h) = u.host_str() else { return false };
    let h = h.trim_start_matches('[').trim_end_matches(']');
    let Ok(ip) = h.parse::<IpAddr>() else {
        let d = h.trim_end_matches('.').to_ascii_lowercase();
        return !(d == "localhost"
            || d.ends_with(".localhost")
            || d.ends_with(".local")
            || d.ends_with(".internal")
            || !d.contains('.'));
    };
    let ip = match ip {
        IpAddr::V6(a) => a.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    };
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            !(a.is_loopback()
                || a.is_private()
                || a.is_link_local()
                || a.is_unspecified()
                || a.is_broadcast()
                || o[0] == 0
                || (o[0] == 100 && (64..128).contains(&o[1])))
        }
        IpAddr::V6(a) => {
            let first = a.segments()[0];
            !(a.is_loopback()
                || a.is_unspecified()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80)
        }
    }
}

/// `https://host[:port]` of the model service's URL, or None when it is not a public https address.
fn origin(url: &str) -> Option<String> {
    origin_with(url, allow_local())
}

fn origin_with(url: &str, allow_local: bool) -> Option<String> {
    let u = reqwest::Url::parse(url.trim()).ok()?;
    if !allow_local && (u.scheme() != "https" || !public_host(&u)) {
        return None;
    }
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
        return None;
    }
    Some(u.origin().ascii_serialization())
}

pub async fn load(s: &AppState) -> AiSettings {
    let v: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'ai'")
        .fetch_optional(&s.db)
        .await
        .ok()
        .flatten();
    v.and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

/// The stored key is tied to the address it was entered for: it is never sent to another one.
#[derive(Serialize, Deserialize)]
struct StoredKey {
    origin: String,
    sealed: String,
}

const KEY_CONTEXT: &str = "ai:key";

async fn stored_key(s: &AppState) -> Option<StoredKey> {
    let v: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'ai_key'")
        .fetch_optional(&s.db)
        .await
        .ok()
        .flatten();
    v.and_then(|v| serde_json::from_str(&v).ok())
}

/// The key to use with `base_url`: the stored one only if it was entered for the same address.
pub(crate) async fn key_for(s: &AppState, base_url: &str) -> Result<String, String> {
    let Some(k) = stored_key(s).await else {
        return Err("no API key saved: enter the key in AI settings".into());
    };
    if origin(base_url).as_deref() != Some(k.origin.as_str()) {
        return Err("the saved API key belongs to another address: enter the key again".into());
    }
    let plain = s
        .sealer
        .open(KEY_CONTEXT, &k.sealed)
        .map_err(|_| "the saved API key cannot be read: enter it again".to_string())?;
    String::from_utf8(plain).map_err(|_| "bad saved key".into())
}

fn config(set: &AiSettings, key: String) -> Config {
    Config {
        protocol: set.protocol,
        base_url: set.base_url.trim().to_string(),
        api_key: key,
        model: set.model.trim().to_string(),
        max_tokens: set.max_tokens,
        timeout: Duration::from_secs(set.timeout_s.clamp(10, 600) as u64),
    }
}

/// Settings and model config for a feature, or why it cannot run.
pub async fn ready(s: &AppState, f: Feature) -> Result<(AiSettings, Config), String> {
    let set = load(s).await;
    if !set.on(f) {
        return Err("this AI feature is turned off".into());
    }
    if origin(&set.base_url).is_none() {
        return Err(BAD_URL.into());
    }
    let key = key_for(s, &set.base_url).await?;
    let cfg = config(&set, key);
    Ok((set, cfg))
}

/// Start of the current UTC day, for the daily request limit.
fn day_start_utc(now: i64) -> i64 {
    now - now.rem_euclid(86_400_000)
}

/// Counts and records model requests of one run.
pub struct Run<'a> {
    s: &'a AppState,
    feature: Feature,
    model: String,
    left: Option<AtomicU32>,
    used: Mutex<Vec<Usage>>,
}

impl<'a> Run<'a> {
    pub async fn new(s: &'a AppState, set: &AiSettings, feature: Feature) -> Run<'a> {
        let left = if set.daily_limit == 0 {
            None
        } else {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM ai_usage WHERE ts >= ? AND feature != 'mcp'",
            )
            .bind(day_start_utc(now_ms()))
            .fetch_one(&s.db)
            .await
            .unwrap_or(0);
            Some(AtomicU32::new(set.daily_limit.saturating_sub(n as u32)))
        };
        Run {
            s,
            feature,
            model: set.model.trim().to_string(),
            left,
            used: Mutex::new(Vec::new()),
        }
    }

    pub fn gate(&self) -> Result<(), String> {
        match &self.left {
            None => Ok(()),
            Some(left) => {
                let mut n = left.load(Ordering::SeqCst);
                loop {
                    if n == 0 {
                        return Err(
                            "the daily AI request limit is reached (change it in AI settings)"
                                .into(),
                        );
                    }
                    match left.compare_exchange(n, n - 1, Ordering::SeqCst, Ordering::SeqCst) {
                        Ok(_) => return Ok(()),
                        Err(now) => n = now,
                    }
                }
            }
        }
    }

    pub fn meter(&self, u: Usage) {
        self.used.lock().expect("usage lock").push(u);
    }

    /// Write the requests made to `ai_usage`.
    pub async fn finish(&self) {
        let used = std::mem::take(&mut *self.used.lock().expect("usage lock"));
        for u in used {
            let _ = sqlx::query("INSERT INTO ai_usage (ts, feature, model, input_tokens, output_tokens) VALUES (?, ?, ?, ?, ?)")
                .bind(now_ms())
                .bind(self.feature.name())
                .bind(&self.model)
                .bind(u.input as i64)
                .bind(u.output as i64)
                .execute(&self.s.db)
                .await;
        }
    }
}

pub fn ai_error(e: AiError) -> ApiError {
    let status = match e {
        AiError::Stopped(_) => StatusCode::TOO_MANY_REQUESTS,
        _ => StatusCode::BAD_GATEWAY,
    };
    ApiError::new(status, e.to_string())
}

/// Instruction for the answer language.
pub fn lang_line(lang: &str) -> &'static str {
    if lang == "zh" {
        "Write in Simplified Chinese (简体中文)."
    } else {
        "Write in English."
    }
}

// ---------- endpoints ----------

async fn usage_view(s: &AppState) -> Value {
    let now = now_ms();
    let today: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM ai_usage WHERE ts >= ? AND feature != 'mcp'")
            .bind(day_start_utc(now))
            .fetch_one(&s.db)
            .await
            .unwrap_or(0);
    let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
        "SELECT feature, COUNT(*), COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0)
         FROM ai_usage WHERE ts >= ? AND feature != 'mcp' GROUP BY feature ORDER BY feature",
    )
    .bind(now - 30 * 86_400_000)
    .fetch_all(&s.db)
    .await
    .unwrap_or_default();
    json!({
        "today_requests": today,
        "last_30_days": rows.into_iter().map(|(f, n, i, o)| json!({"feature": f, "requests": n, "input_tokens": i, "output_tokens": o})).collect::<Vec<_>>(),
    })
}

async fn settings_view(s: &AppState) -> Value {
    let set = load(s).await;
    let key = stored_key(s).await;
    json!({
        "settings": set,
        "key_set": key.is_some(),
        // The address the saved key was entered for: a different base_url needs the key again.
        "key_origin": key.map(|k| k.origin),
        "usage": usage_view(s).await,
    })
}

pub async fn get_settings(_: Authed, State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(settings_view(&s).await)
}

#[derive(Deserialize)]
pub struct PutSettings {
    settings: AiSettings,
    /// Absent: keep the saved key. Empty: remove it. Otherwise: the new key.
    #[serde(default)]
    api_key: Option<String>,
}

fn invalid(problems: Vec<&'static str>) -> ApiError {
    ApiError::with_details(
        StatusCode::BAD_REQUEST,
        "invalid AI settings",
        json!(problems),
    )
}

pub async fn put_settings(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<PutSettings>,
) -> Result<Json<Value>, ApiError> {
    let problems = b.settings.problems();
    if !problems.is_empty() {
        return Err(invalid(problems));
    }
    let origin = origin(&b.settings.base_url).ok_or_else(ApiError::internal)?;
    let mut tx = s.db.begin().await?;
    match b.api_key.as_deref().map(str::trim) {
        Some("") => {
            sqlx::query("DELETE FROM settings WHERE key = 'ai_key'")
                .execute(&mut *tx)
                .await?;
        }
        Some(k) => {
            let sealed = s
                .sealer
                .seal(KEY_CONTEXT, k.as_bytes())
                .map_err(|_| ApiError::internal())?;
            let v = serde_json::to_string(&StoredKey { origin, sealed })
                .map_err(|_| ApiError::internal())?;
            sqlx::query("INSERT INTO settings (key, value) VALUES ('ai_key', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
                .bind(v)
                .execute(&mut *tx)
                .await?;
        }
        None => {
            // A saved key stays tied to its address; turning features on for another address needs the key again.
            if let Some(k) = stored_key(&s).await {
                if k.origin != origin && b.settings.enabled {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "the address changed: enter the API key for the new address",
                    ));
                }
            }
        }
    }
    sqlx::query("INSERT INTO settings (key, value) VALUES ('ai', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(serde_json::to_string(&b.settings).map_err(|_| ApiError::internal())?)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(settings_view(&s).await))
}

/// Try the given settings (not saved) with a tiny request.
pub async fn test(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<PutSettings>,
) -> Result<Json<Value>, ApiError> {
    let problems = b.settings.problems();
    if !problems.is_empty() {
        return Err(invalid(problems));
    }
    let key = match b.api_key.as_deref().map(str::trim) {
        Some(k) if !k.is_empty() => k.to_string(),
        _ => key_for(&s, &b.settings.base_url)
            .await
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?,
    };
    let cfg = config(&b.settings, key);
    let run = Run::new(&s, &b.settings, Feature::Test).await;
    let started = std::time::Instant::now();
    let r = sealpilot_ai::complete(
        &s.push_http,
        &cfg,
        "You are a connection test. Reply with exactly: OK",
        "Reply with OK.",
        &|| run.gate(),
        &|u| run.meter(u),
    )
    .await;
    run.finish().await;
    let ans = r.map_err(ai_error)?;
    Ok(Json(json!({
        "reply": ans.text.chars().take(200).collect::<String>(),
        "ms": started.elapsed().as_millis() as u64,
        "usage": ans.usage,
    })))
}

/// Models the service offers, for the settings form (with the given or saved key).
pub async fn models(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<PutSettings>,
) -> Result<Json<Value>, ApiError> {
    if origin(&b.settings.base_url).is_none() {
        return Err(invalid(vec![BAD_URL]));
    }
    let key = match b.api_key.as_deref().map(str::trim) {
        Some(k) if !k.is_empty() => k.to_string(),
        _ => key_for(&s, &b.settings.base_url)
            .await
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?,
    };
    let mut set = b.settings;
    set.timeout_s = set.timeout_s.clamp(10, 30);
    let ids = sealpilot_ai::list_models(&s.push_http, &config(&set, key))
        .await
        .map_err(ai_error)?;
    Ok(Json(json!({"models": ids})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_off_and_valid() {
        let s = AiSettings::default();
        assert!(!s.on(Feature::Ask) && !s.on(Feature::AlertAdvice));
        assert!(s.problems().is_empty());
        let mut s = s;
        s.enabled = true;
        assert!(!s.on(Feature::Ask), "each feature has its own switch");
        s.features.ask = true;
        assert!(s.on(Feature::Ask));
        s.base_url = "ftp://x".into();
        assert!(!s.problems().is_empty());
    }

    #[test]
    fn origins() {
        assert_eq!(
            origin_with("https://api.deepseek.com/v1/", false).as_deref(),
            Some("https://api.deepseek.com")
        );
        assert_eq!(origin_with("api.openai.com", false), None);
        for local in [
            "http://api.openai.com/v1",
            "https://127.0.0.1:11434/v1",
            "https://localhost/v1",
            "https://ollama.local/v1",
            "https://10.0.0.5/v1",
            "https://192.168.1.2/v1",
            "https://172.20.0.1/v1",
            "https://169.254.169.254/",
            "https://100.100.1.1/",
            "https://[::1]/v1",
            "https://[fd00::1]/v1",
            "https://[::ffff:127.0.0.1]/v1",
            "https://intranet/v1",
        ] {
            assert_eq!(origin_with(local, false), None, "{local}");
        }
        assert!(origin_with("https://8.8.8.8/v1", false).is_some());
    }
}
