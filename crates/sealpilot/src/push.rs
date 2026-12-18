//! Browser push: the server's VAPID key, device subscriptions and sending to them.

use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use sealpilot_notify::{web_push, PushError, Vapid};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// Push services ask for a contact; this one points nowhere and identifies nobody.
const CONTACT: &str = "mailto:noreply@sealpilot.invalid";

/// The VAPID key pair, created on first use and stored sealed.
pub async fn vapid(s: &AppState) -> anyhow::Result<Vapid> {
    let sealed: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'vapid'")
            .fetch_optional(&s.db)
            .await?;
    if let Some(v) = sealed {
        let b = s.sealer.open("vapid", &v)?;
        return Vapid::from_bytes(&b)
            .ok_or_else(|| anyhow::anyhow!("stored push key is unreadable"));
    }
    let k = Vapid::generate();
    let v = s.sealer.seal("vapid", &k.to_bytes())?;
    // Two first requests at once: keep whichever was stored first.
    sqlx::query("INSERT OR IGNORE INTO settings (key, value) VALUES ('vapid', ?)")
        .bind(v)
        .execute(&s.db)
        .await?;
    Box::pin(vapid(s)).await
}

fn internal(e: impl std::fmt::Display) -> ApiError {
    tracing::error!("push: {e}");
    ApiError::internal()
}

pub async fn public_key(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Result<Json<Value>, ApiError> {
    let k = vapid(&s).await.map_err(internal)?;
    Ok(Json(json!({"public_key": k.public_key()})))
}

#[derive(Deserialize)]
pub struct Subscribe {
    subscription: Value,
    #[serde(default)]
    label: String,
}

fn endpoint_hash(sub: &Value) -> Option<String> {
    let ep = sub.get("endpoint")?.as_str()?;
    ep.starts_with("https://")
        .then(|| hex::encode(Sha256::digest(ep.as_bytes())))
}

pub async fn subscribe(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<Subscribe>,
) -> Result<Json<Value>, ApiError> {
    let hash = endpoint_hash(&b.subscription).ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "the subscription has no https endpoint",
        )
    })?;
    if b.subscription.pointer("/keys/p256dh").is_none()
        || b.subscription.pointer("/keys/auth").is_none()
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "the subscription has no keys",
        ));
    }
    let label: String = b.label.chars().take(60).collect();
    let mut tx = s.db.begin().await?;
    sqlx::query("DELETE FROM push_subscriptions WHERE endpoint_hash = ?")
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
    let id = sqlx::query("INSERT INTO push_subscriptions (endpoint_hash, label, secret, created_at) VALUES (?, ?, '', ?)")
        .bind(&hash)
        .bind(&label)
        .bind(now_ms())
        .execute(&mut *tx)
        .await?
        .last_insert_rowid();
    let sealed = s
        .sealer
        .seal(&format!("push:{id}"), b.subscription.to_string().as_bytes())
        .map_err(internal)?;
    sqlx::query("UPDATE push_subscriptions SET secret = ? WHERE id = ?")
        .bind(sealed)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({"id": id, "label": label})))
}

pub async fn list(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let rows: Vec<(i64, String, i64)> =
        sqlx::query_as("SELECT id, label, created_at FROM push_subscriptions ORDER BY id")
            .fetch_all(&s.db)
            .await?;
    Ok(Json(json!(rows
        .into_iter()
        .map(|(id, label, at)| json!({"id": id, "label": label, "created_at": at}))
        .collect::<Vec<_>>())))
}

pub async fn remove(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    sqlx::query("DELETE FROM push_subscriptions WHERE id = ?")
        .bind(id)
        .execute(&s.db)
        .await?;
    Ok(Json(json!({"ok": true})))
}

pub async fn test(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let n = send_to(
        &s,
        Some(id),
        "SealPilot",
        "Test message: notifications work on this device.",
    )
    .await;
    if n == 0 {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "the push service did not accept the message",
        ));
    }
    Ok(Json(json!({"ok": true})))
}

/// Push to every subscribed device (or one). Returns how many accepted it. Devices that unsubscribed are removed.
pub async fn send_to(s: &AppState, only: Option<i64>, title: &str, text: &str) -> usize {
    let rows: Vec<(i64, String)> = match only {
        Some(id) => {
            sqlx::query_as("SELECT id, secret FROM push_subscriptions WHERE id = ?")
                .bind(id)
                .fetch_all(&s.db)
                .await
        }
        None => {
            sqlx::query_as("SELECT id, secret FROM push_subscriptions")
                .fetch_all(&s.db)
                .await
        }
    }
    .unwrap_or_default();
    if rows.is_empty() {
        return 0;
    }
    let Ok(k) = vapid(s).await else { return 0 };
    let mut ok = 0;
    for (id, sealed) in rows {
        let Some(sub) = s
            .sealer
            .open(&format!("push:{id}"), &sealed)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            continue;
        };
        match web_push(&s.push_http, &k, CONTACT, &sub, title, text).await {
            Ok(()) => ok += 1,
            Err(PushError::Gone) => {
                tracing::info!("push device {id} unsubscribed; removing it");
                let _ = sqlx::query("DELETE FROM push_subscriptions WHERE id = ?")
                    .bind(id)
                    .execute(&s.db)
                    .await;
            }
            Err(PushError::Other(e)) => tracing::warn!("push device {id}: {e}"),
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_endpoints() {
        assert!(endpoint_hash(&json!({"endpoint": "http://x"})).is_none());
        assert_eq!(
            endpoint_hash(&json!({"endpoint": "https://push.example/abc"}))
                .unwrap()
                .len(),
            64
        );
    }
}
