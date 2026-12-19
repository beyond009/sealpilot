//! Errors as the browser expects them (`{"error": …}` with the status the old endpoints used), and small
//! helpers the `ai.*` plugins share.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use sealpilot_core::RuleSettings;
use sealpilot_kernel::{Ctx, KernelError, LlmFailure};
use serde_json::json;

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The text to show for an error. Internal errors are logged, not shown.
pub fn message(e: &anyhow::Error) -> String {
    if let Some(f) = LlmFailure::of(e) {
        return f.to_string();
    }
    match KernelError::of(e) {
        Some(KernelError::InvalidConfig(p)) => p.join("; "),
        Some(k) => k.to_string(),
        None => {
            tracing::error!("ai: {e:#}");
            "internal error".into()
        }
    }
}

/// The HTTP status for an error: settings that stop a feature 400, limits 429, the model service 502.
pub fn status(e: &anyhow::Error) -> StatusCode {
    if let Some(f) = LlmFailure::of(e) {
        return match f {
            LlmFailure::NotReady(_) => StatusCode::BAD_REQUEST,
            LlmFailure::Stopped(_) => StatusCode::TOO_MANY_REQUESTS,
            _ => StatusCode::BAD_GATEWAY,
        };
    }
    match KernelError::of(e) {
        Some(KernelError::PermissionDenied { .. }) => StatusCode::FORBIDDEN,
        Some(KernelError::RateLimited(_)) => StatusCode::TOO_MANY_REQUESTS,
        Some(KernelError::InvalidConfig(_) | KernelError::PrivacyRefused(_)) => {
            StatusCode::BAD_REQUEST
        }
        Some(KernelError::Unavailable(_)) => StatusCode::SERVICE_UNAVAILABLE,
        Some(KernelError::Timeout(_)) => StatusCode::BAD_GATEWAY,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// An error response.
pub fn fail(e: anyhow::Error) -> Response {
    (status(&e), Json(json!({"error": message(&e)}))).into_response()
}

/// A 400 with this text.
pub fn bad(msg: impl Into<String>) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": msg.into()}))).into_response()
}

/// A 400 error carrying `msg` (for `?` in handlers that map errors with [`fail`]).
pub fn invalid(msg: impl Into<String>) -> anyhow::Error {
    KernelError::InvalidConfig(vec![msg.into()]).into()
}

/// The owner's rule settings.
pub async fn rules(ctx: &Ctx) -> anyhow::Result<RuleSettings> {
    Ok(serde_json::from_value(ctx.journal().rules().await?)?)
}

/// The `feature` and `set_feature` rpcs every `ai.*` plugin serves for its row in the AI settings and its tab:
/// the owner's switch, the feature's settings, and whether it can run now (`ready`, or `why` not).
pub fn feature_rpcs(ctx: &Ctx) -> anyhow::Result<()> {
    ctx.rpc(
        "feature",
        |ctx: Ctx, _| async move { feature_view(&ctx).await },
    )?;
    ctx.rpc(
        "set_feature",
        |ctx: Ctx, body: serde_json::Value| async move {
            let on = body.get("on").and_then(serde_json::Value::as_bool);
            let settings = body.get("settings").cloned().unwrap_or(json!({}));
            let cur = ctx.llm().feature().await?;
            ctx.llm()
                .set_feature(on.unwrap_or(cur.on), settings)
                .await?;
            feature_view(&ctx).await
        },
    )?;
    Ok(())
}

async fn feature_view(ctx: &Ctx) -> anyhow::Result<serde_json::Value> {
    let f = ctx.llm().feature().await?;
    let ready = ctx.llm().ready().await;
    Ok(json!({
        "on": f.on,
        "ai_on": f.ai_on,
        "model": f.model,
        "settings": f.settings,
        "ready": ready.is_ok(),
        "why": ready.err(),
    }))
}
