//! iPhone Health, as the app sees it. The work is done by the built-in plugin `health.ios-shortcut`
//! (`plugins/health-ios-shortcut`): it reads what the Shortcut sends, owns the `health_days` table (adopted in
//! place) and provides the `health` service that `ai.mind` reads.
//!
//! The Shortcut's old addresses keep working: `POST /hook/health` (token in `Authorization: Bearer`) and
//! `POST /hook/health/{token}`. The app checks the token through the plugin's `health.link` service (the
//! plugin keeps only a hash, compared in constant time) and hands the send to the plugin's hook, where the body
//! cap (64 KiB) and the send limit (30 an hour) apply. The token is set up from `ai.mind`'s iPhone Health card
//! through that service (`write:health`); a token the app kept before the plugin moves into the plugin once,
//! at start ([`migrate_token`]). The plugin's own address `/hook/health.ios-shortcut/` takes the plugin's hook
//! token from the Plugins page. The figures are never logged; they reach a model only through the
//! `ai.mind` plugin, with the owner's switch on.

use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use sealpilot_kernel::{HealthLink, HealthStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

pub use sealpilot_plugin_health_ios_shortcut::{day_string, BODY_LIMIT, ID as PLUGIN_ID};
use sealpilot_plugin_health_ios_shortcut::{TokenRecord, TOKEN_KEY};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct HealthSettings {
    /// From before the plugin kept the token; moved into the plugin by [`migrate_token`].
    #[serde(skip_serializing_if = "Option::is_none")]
    token_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_created_at: Option<i64>,
    /// From before the plugin; the plugin now keeps the last send.
    last_at: Option<i64>,
    last_raw: Option<String>,
    last_parsed: Option<Value>,
}

async fn settings(db: &sqlx::SqlitePool) -> HealthSettings {
    let v: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'health'")
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    v.and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

/// Moves a Shortcut token the app kept (its hash, in `settings.health`) into the plugin's KV, where the
/// `health.link` service reads it, unless the plugin already has one. Runs once at start, before the plugins
/// apply; afterwards the app keeps no token.
pub async fn migrate_token(db: &sqlx::SqlitePool) -> anyhow::Result<()> {
    let mut h = settings(db).await;
    let Some(hash) = h.token_hash.take() else {
        return Ok(());
    };
    let rec = TokenRecord {
        hash,
        created_at: h.token_created_at.take().unwrap_or_else(now_ms),
    };
    let mut tx = db.begin().await?;
    sqlx::query(
        "INSERT OR IGNORE INTO kernel_kv (plugin, key, value, updated_at) VALUES (?, ?, ?, ?)",
    )
    .bind(PLUGIN_ID)
    .bind(TOKEN_KEY)
    .bind(serde_json::to_string(&rec)?)
    .bind(now_ms())
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE settings SET value = ? WHERE key = 'health'")
        .bind(serde_json::to_string(&h)?)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// The `health.link` service, if the plugin runs.
fn link(s: &AppState) -> Result<Arc<dyn HealthLink>, ApiError> {
    s.kernel.service::<dyn HealthLink>().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "the iPhone Health plugin is turned off",
        )
    })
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

/// The `health` service, if a provider (the plugin) is running.
fn service(s: &AppState) -> Option<Arc<dyn HealthStore>> {
    s.kernel.service::<dyn HealthStore>()
}

/// The latest days, newest first, through the `health` service. Empty when no provider runs.
pub async fn load(s: &AppState, limit: i64) -> anyhow::Result<Vec<HealthDay>> {
    let Some(h) = service(s) else {
        return Ok(Vec::new());
    };
    Ok(h.days(limit.clamp(0, 10_000) as u32)
        .await?
        .into_iter()
        .map(|d| HealthDay {
            day: d.day,
            ts: d.ts,
            sleep_min: d.sleep_min,
            hrv_ms: d.hrv_ms,
            resting_hr: d.resting_hr,
            steps: d.steps,
        })
        .collect())
}

// ---------- the old hook addresses ----------

fn deny(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({"ok": false, "error": msg}))).into_response()
}

pub async fn hook(State(s): State<Arc<AppState>>, headers: HeaderMap, body: String) -> Response {
    receive(&s, &headers, None, body).await
}

pub async fn hook_with_token(
    State(s): State<Arc<AppState>>,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: String,
) -> Response {
    receive(&s, &headers, Some(&token), body).await
}

async fn receive(
    s: &AppState,
    headers: &HeaderMap,
    path_token: Option<&str>,
    body: String,
) -> Response {
    let Ok(link) = link(s) else {
        return deny(
            StatusCode::SERVICE_UNAVAILABLE,
            "the iPhone Health plugin is turned off",
        );
    };
    if !link.state().await.is_ok_and(|st| st.token_set) {
        return deny(
            StatusCode::UNAUTHORIZED,
            "iPhone Health is not set up in SealPilot",
        );
    }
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
    let ok = match given {
        Some(t) => link.check_token(&t).await.unwrap_or(false),
        None => false,
    };
    if !ok {
        return deny(StatusCode::UNAUTHORIZED, "missing or wrong token");
    }
    if s.kernel.state_of(PLUGIN_ID) != Some(sealpilot_kernel::PluginState::Active) {
        return deny(
            StatusCode::SERVICE_UNAVAILABLE,
            "the iPhone Health plugin is turned off",
        );
    }
    let req = Request::post("/")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .expect("request");
    s.kernel.call_hook(PLUGIN_ID, req).await
}

// ---------- settings endpoints ----------
//
// The page's iPhone Health card (in `ai.mind`) goes through `/api/p/ai.mind/health*`, which reaches the plugin
// through the kernel with `read:health` and `write:health`. These app endpoints remain for scripts and use the
// same services.

/// GET /api/health: whether it is set up, the last send, and the recent days.
pub async fn get(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let h = settings(&s.db).await;
    let days = load(&s, 30).await.map_err(|_| ApiError::internal())?;
    let last = match service(&s) {
        Some(svc) => svc.last_send().await.ok().flatten(),
        None => None,
    };
    let (last_at, last_raw, last_parsed) = match last {
        Some(l) => (Some(l.at), l.raw, l.parsed),
        None => (h.last_at, h.last_raw.clone(), h.last_parsed.clone()),
    };
    let state = match link(&s) {
        Ok(l) => l.state().await.unwrap_or_default(),
        Err(_) => Default::default(),
    };
    let days: Vec<Value> = days
        .iter()
        .map(|d| {
            let mut v = json!(d);
            v["date"] = json!(day_string(d.day));
            v
        })
        .collect();
    Ok(Json(json!({
        "token_set": state.token_set,
        "token_created_at": state.created_at,
        "last_at": last_at,
        "last_raw": last_raw,
        "last_parsed": last_parsed,
        "plugin": PLUGIN_ID,
        "plugin_on": service(&s).is_some(),
        "days": days,
        "app_url": crate::journal::app_url(&s).await,
    })))
}

/// POST /api/health/token: a new token, replacing any old one. Shown once.
pub async fn new_token(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let token = link(&s)?
        .new_token()
        .await
        .map_err(|_| ApiError::internal())?;
    Ok(Json(json!({"token": token})))
}

/// DELETE /api/health/token: stop accepting sends. `?data=1` also deletes the stored figures.
pub async fn delete_token(
    _: Authed,
    State(s): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    link(&s)?
        .disconnect(q.get("data").is_some_and(|v| v == "1"))
        .await
        .map_err(|_| ApiError::internal())?;
    // Anything the app kept from before the plugin goes too.
    let mut h = settings(&s.db).await;
    h.last_raw = None;
    h.last_parsed = None;
    h.last_at = None;
    sqlx::query("UPDATE settings SET value = ? WHERE key = 'health'")
        .bind(serde_json::to_string(&h).map_err(|_| ApiError::internal())?)
        .execute(&s.db)
        .await?;
    Ok(Json(json!({"ok": true})))
}
