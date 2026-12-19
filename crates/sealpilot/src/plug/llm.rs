//! The owner's AI settings as the kernel's [`LlmPolicy`]: which `llm.*` provider plugin, model service and key
//! serve each `ai.*` plugin, the per-feature switches, the daily request limit, and usage accounting. Plus the
//! connection endpoints of the AI settings page (`/api/kernel/llm`).
//!
//! Everything is off until the owner turns it on, feature by feature. The settings are the app's `ai` row and
//! the sealed key its `ai_key` row (both read in place, as before). The key is tied to the address it was entered
//! for and never sent anywhere else; the kernel attaches it to the provider's request and the provider plugin
//! never reads it. Usage goes to the `ai_usage` table, one row per model request, under the feature's old name.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use sealpilot_ai::Protocol;
use sealpilot_kernel::{
    provider_for, KernelError, LlmConnection, LlmFailure, LlmFeature, LlmKey, LlmPolicy, LlmRoute,
    LlmUsage, Result, SecretRef,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::SqlitePool;

use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};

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

/// One switch per feature plugin (the names predate the plugins and stay, so the stored row reads as before).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Features {
    pub ask: bool,
    pub trade_review: bool,
    pub daily_note: bool,
    pub weekly_review: bool,
    pub alert_advice: bool,
    pub rule_coach: bool,
    pub precedent: bool,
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

/// The feature name of a plugin (the `ai_usage.feature` value and the switch it uses). Other plugins with
/// `llm:use` count as `plugins` and need only the master switch.
pub fn feature_of(plugin: &str) -> &'static str {
    match plugin {
        "ai.chat" => "ask",
        "ai.review" => "trade_review",
        "ai.daily" => "daily_note",
        "ai.weekly" => "weekly_review",
        "ai.alert-advice" => "alert_advice",
        "ai.coach" => "rule_coach",
        "ai.precedent" => "precedent",
        "ai.mind" => "mind",
        _ => "plugins",
    }
}

impl Features {
    fn get(&self, f: &str) -> Option<bool> {
        Some(match f {
            "ask" => self.ask,
            "trade_review" => self.trade_review,
            "daily_note" => self.daily_note,
            "weekly_review" => self.weekly_review,
            "alert_advice" => self.alert_advice,
            "rule_coach" => self.rule_coach,
            "precedent" => self.precedent,
            "mind" => self.mind,
            _ => return None,
        })
    }

    fn set(&mut self, f: &str, on: bool) {
        match f {
            "ask" => self.ask = on,
            "trade_review" => self.trade_review = on,
            "daily_note" => self.daily_note = on,
            "weekly_review" => self.weekly_review = on,
            "alert_advice" => self.alert_advice = on,
            "rule_coach" => self.rule_coach = on,
            "precedent" => self.precedent = on,
            "mind" => self.mind = on,
            _ => {}
        }
    }

    fn any(&self) -> bool {
        self.ask
            || self.trade_review
            || self.daily_note
            || self.weekly_review
            || self.alert_advice
            || self.rule_coach
            || self.precedent
            || self.mind
    }
}

impl AiSettings {
    /// The master switch and the feature's own switch (`plugins` needs only the master switch).
    pub fn on(&self, feature: &str) -> bool {
        self.enabled && self.features.get(feature).unwrap_or(true)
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

    /// The feature's own settings, as the plugin sees them.
    fn feature_settings(&self, feature: &str) -> Value {
        match feature {
            "weekly_review" => json!({"weekly_day": self.weekly_day}),
            "alert_advice" => json!({"alert_hourly_limit": self.alert_hourly_limit}),
            _ => json!({}),
        }
    }
}

const BAD_URL: &str = "base_url must be an https:// address of a model service on the internet";

/// A host name or address that cannot be a model service on the internet. The kernel checks again after DNS,
/// on every request.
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
    sealpilot_kernel::is_public_ip(ip)
}

/// `https://host[:port]` of the model service's URL, or None when it is not a public https address.
pub fn origin(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url.trim()).ok()?;
    if !public_host(&u) {
        return None;
    }
    sealpilot_kernel::llm_origin(url)
}

/// The stored key is tied to the address it was entered for: it is never sent to another one.
#[derive(Serialize, Deserialize)]
struct StoredKey {
    origin: String,
    sealed: String,
}

const KEY_CONTEXT: &str = "ai:key";

pub async fn load(db: &SqlitePool) -> AiSettings {
    let v: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'ai'")
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    v.and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

async fn save(db: &SqlitePool, set: &AiSettings) -> anyhow::Result<()> {
    sqlx::query("INSERT INTO settings (key, value) VALUES ('ai', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(serde_json::to_string(set)?)
        .execute(db)
        .await?;
    Ok(())
}

async fn stored_key(db: &SqlitePool) -> Option<StoredKey> {
    let v: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'ai_key'")
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    v.and_then(|v| serde_json::from_str(&v).ok())
}

/// Whether the saved key may go to `base_url`, or why not.
async fn key_check(db: &SqlitePool, base_url: &str) -> std::result::Result<(), String> {
    let Some(k) = stored_key(db).await else {
        return Err("no API key saved: enter the key in AI settings".into());
    };
    if origin(base_url).as_deref() != Some(k.origin.as_str()) {
        return Err("the saved API key belongs to another address: enter the key again".into());
    }
    Ok(())
}

/// The saved key for `base_url`, opened. Only the kernel's secret backend calls this (`llm/default`).
pub(crate) async fn key_for(s: &AppState, base_url: &str) -> std::result::Result<String, String> {
    key_check(&s.db, base_url).await?;
    let k = stored_key(&s.db).await.ok_or("no API key saved")?;
    let plain = s
        .sealer
        .open(KEY_CONTEXT, &k.sealed)
        .map_err(|_| "the saved API key cannot be read: enter it again".to_string())?;
    String::from_utf8(plain).map_err(|_| "bad saved key".into())
}

fn connection(set: &AiSettings, key: LlmKey) -> LlmConnection {
    LlmConnection {
        protocol: protocol_name(set.protocol).into(),
        base_url: set.base_url.trim().to_string(),
        model: set.model.trim().to_string(),
        max_tokens: set.max_tokens,
        timeout: Duration::from_secs(set.timeout_s.clamp(10, 600) as u64),
        key,
    }
}

fn protocol_name(p: Protocol) -> &'static str {
    match p {
        Protocol::OpenAi => "openai",
        Protocol::Anthropic => "anthropic",
        Protocol::Gemini => "gemini",
    }
}

/// Start of the current UTC day, for the daily request limit.
fn day_start_utc(now: i64) -> i64 {
    now - now.rem_euclid(86_400_000)
}

async fn requests_today(db: &SqlitePool) -> u32 {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM ai_usage WHERE ts >= ? AND feature != 'mcp'")
        .bind(day_start_utc(now_ms()))
        .fetch_one(db)
        .await
        .unwrap_or(0)
        .max(0) as u32
}

async fn daily_left(db: &SqlitePool, set: &AiSettings) -> Option<u32> {
    if set.daily_limit == 0 {
        return None;
    }
    Some(set.daily_limit.saturating_sub(requests_today(db).await))
}

async fn record(db: &SqlitePool, feature: &str, model: &str, usage: &[LlmUsage]) {
    for u in usage {
        if let Err(e) = sqlx::query("INSERT INTO ai_usage (ts, feature, model, input_tokens, output_tokens) VALUES (?, ?, ?, ?, ?)")
            .bind(now_ms())
            .bind(feature)
            .bind(model)
            .bind(u.input as i64)
            .bind(u.output as i64)
            .execute(db)
            .await
        {
            tracing::warn!("ai usage not recorded: {e}");
        }
    }
}

/// The kernel's [`LlmPolicy`]: the owner's AI settings.
pub struct AppLlmPolicy {
    pub db: SqlitePool,
}

#[async_trait]
impl LlmPolicy for AppLlmPolicy {
    async fn route(&self, plugin: &str) -> std::result::Result<LlmRoute, String> {
        let set = load(&self.db).await;
        if !set.on(feature_of(plugin)) {
            return Err("this AI feature is turned off".into());
        }
        if origin(&set.base_url).is_none() {
            return Err(BAD_URL.into());
        }
        key_check(&self.db, &set.base_url).await?;
        Ok(LlmRoute {
            provider: provider_for(protocol_name(set.protocol)).to_string(),
            daily_left: daily_left(&self.db, &set).await,
            conn: connection(&set, LlmKey::stored(SecretRef::llm("default"))),
        })
    }

    async fn record(&self, plugin: &str, model: &str, usage: &[LlmUsage]) {
        record(&self.db, feature_of(plugin), model, usage).await;
    }

    async fn feature(&self, plugin: &str) -> LlmFeature {
        let set = load(&self.db).await;
        let f = feature_of(plugin);
        LlmFeature {
            on: set.on(f),
            ai_on: set.enabled,
            model: set.model.trim().to_string(),
            settings: set.feature_settings(f),
        }
    }

    async fn set_feature(&self, plugin: &str, on: bool, settings: Value) -> Result<LlmFeature> {
        let f = feature_of(plugin);
        if f == "plugins" {
            return Err(KernelError::InvalidConfig(vec![
                "this plugin has no switch of its own in the AI settings".into(),
            ])
            .into());
        }
        let mut set = load(&self.db).await;
        // With AI off, the switches left from before do not come back on with this one.
        if !set.enabled {
            set.features = Features::default();
        }
        set.features.set(f, on);
        match f {
            "weekly_review" => {
                if let Some(d) = settings.get("weekly_day").and_then(Value::as_u64) {
                    if !(1..=7).contains(&d) {
                        return Err(KernelError::InvalidConfig(vec![
                            "weekly_day must be 1 to 7".into()
                        ])
                        .into());
                    }
                    set.weekly_day = d as u8;
                }
            }
            "alert_advice" => {
                if let Some(n) = settings.get("alert_hourly_limit").and_then(Value::as_u64) {
                    set.alert_hourly_limit = n.min(1000) as u32;
                }
            }
            _ => {}
        }
        set.enabled = set.features.any();
        save(&self.db, &set).await?;
        Ok(self.feature(plugin).await)
    }
}

// ---------- the connection endpoints (/api/kernel/llm) ----------

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/llm", get(get_settings).put(put_settings))
        .route("/llm/test", post(test))
        .route("/llm/models", post(models))
}

async fn usage_view(db: &SqlitePool) -> Value {
    let now = now_ms();
    let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
        "SELECT feature, COUNT(*), COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0)
         FROM ai_usage WHERE ts >= ? AND feature != 'mcp' GROUP BY feature ORDER BY feature",
    )
    .bind(now - 30 * 86_400_000)
    .fetch_all(db)
    .await
    .unwrap_or_default();
    json!({
        "today_requests": requests_today(db).await,
        "last_30_days": rows.into_iter().map(|(f, n, i, o)| json!({"feature": f, "requests": n, "input_tokens": i, "output_tokens": o})).collect::<Vec<_>>(),
    })
}

async fn settings_view(s: &AppState) -> Value {
    let set = load(&s.db).await;
    let key = stored_key(&s.db).await;
    json!({
        "settings": set,
        "key_set": key.is_some(),
        // The address the saved key was entered for: a different base_url needs the key again.
        "key_origin": key.map(|k| k.origin),
        "usage": usage_view(&s.db).await,
        // Whether the provider plugin for the chosen protocol runs.
        "provider_on": s.kernel.llm_provider_on(protocol_name(set.protocol)),
    })
}

/// GET /api/kernel/llm.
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

/// PUT /api/kernel/llm.
pub async fn put_settings(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<PutSettings>,
) -> std::result::Result<Json<Value>, ApiError> {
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
            if let Some(k) = stored_key(&s.db).await {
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

/// The key for a form's request: the one typed (not saved), or the saved one for that address.
async fn form_key(s: &AppState, b: &PutSettings) -> std::result::Result<LlmKey, ApiError> {
    match b.api_key.as_deref().map(str::trim) {
        Some(k) if !k.is_empty() => Ok(LlmKey::inline(k)),
        _ => {
            key_check(&s.db, &b.settings.base_url)
                .await
                .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
            Ok(LlmKey::stored(SecretRef::llm("default")))
        }
    }
}

fn llm_error(e: anyhow::Error) -> ApiError {
    match e.downcast_ref::<LlmFailure>() {
        Some(LlmFailure::Stopped(m)) => ApiError::new(StatusCode::TOO_MANY_REQUESTS, m.clone()),
        Some(LlmFailure::NotReady(m)) => ApiError::new(StatusCode::BAD_REQUEST, m.clone()),
        Some(f) => ApiError::new(StatusCode::BAD_GATEWAY, f.to_string()),
        None => match KernelError::of(&e) {
            Some(KernelError::Unavailable(m)) => ApiError::new(StatusCode::BAD_GATEWAY, m.clone()),
            _ => ApiError::new(
                StatusCode::BAD_GATEWAY,
                "the model service could not be reached",
            ),
        },
    }
}

/// POST /api/kernel/llm/test: try the given settings (not saved) with a tiny request.
pub async fn test(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<PutSettings>,
) -> std::result::Result<Json<Value>, ApiError> {
    let problems = b.settings.problems();
    if !problems.is_empty() {
        return Err(invalid(problems));
    }
    let key = form_key(&s, &b).await?;
    if daily_left(&s.db, &b.settings).await == Some(0) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "the daily AI request limit is reached (change it in AI settings)",
        ));
    }
    let conn = connection(&b.settings, key);
    let started = std::time::Instant::now();
    let r = s
        .kernel
        .llm_probe(
            provider_for(&conn.protocol),
            &conn,
            "You are a connection test. Reply with exactly: OK",
            "Reply with OK.",
        )
        .await;
    let ans = r.map_err(llm_error)?;
    record(&s.db, "test", &conn.model, std::slice::from_ref(&ans.usage)).await;
    Ok(Json(json!({
        "reply": ans.text.chars().take(200).collect::<String>(),
        "ms": started.elapsed().as_millis() as u64,
        "usage": {"input": ans.usage.input, "output": ans.usage.output},
    })))
}

/// POST /api/kernel/llm/models: the models the service offers, for the settings form.
pub async fn models(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<PutSettings>,
) -> std::result::Result<Json<Value>, ApiError> {
    if origin(&b.settings.base_url).is_none() {
        return Err(invalid(vec![BAD_URL]));
    }
    let key = form_key(&s, &b).await?;
    let mut set = b.settings.clone();
    set.timeout_s = set.timeout_s.clamp(10, 30);
    let conn = connection(&set, key);
    let ids = s
        .kernel
        .llm_models(provider_for(&conn.protocol), &conn)
        .await
        .map_err(llm_error)?;
    Ok(Json(json!({"models": ids})))
}

/// The policy, for [`super::start`].
pub fn policy(db: &SqlitePool) -> Arc<dyn LlmPolicy> {
    Arc::new(AppLlmPolicy { db: db.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_off_and_valid() {
        let s = AiSettings::default();
        assert!(!s.on("ask") && !s.on("alert_advice") && !s.on("plugins"));
        assert!(s.problems().is_empty());
        let mut s = s;
        s.enabled = true;
        assert!(!s.on("ask"), "each feature has its own switch");
        assert!(s.on("plugins"), "other plugins need only the master switch");
        s.features.ask = true;
        assert!(s.on("ask"));
        s.base_url = "ftp://x".into();
        assert!(!s.problems().is_empty());
    }

    #[test]
    fn origins() {
        assert_eq!(
            origin("https://api.deepseek.com/v1/").as_deref(),
            Some("https://api.deepseek.com")
        );
        assert_eq!(origin("api.openai.com"), None);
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
            assert_eq!(origin(local), None, "{local}");
        }
        assert!(origin("https://8.8.8.8/v1").is_some());
    }

    #[test]
    fn plugins_map_to_features() {
        for (p, f) in [
            ("ai.chat", "ask"),
            ("ai.review", "trade_review"),
            ("ai.daily", "daily_note"),
            ("ai.weekly", "weekly_review"),
            ("ai.alert-advice", "alert_advice"),
            ("ai.coach", "rule_coach"),
            ("ai.precedent", "precedent"),
            ("ai.mind", "mind"),
            ("acme.thing", "plugins"),
        ] {
            assert_eq!(feature_of(p), f);
        }
    }
}
