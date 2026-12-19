//! Browser push: device subscriptions. The server's VAPID key, test messages and sending are `notify.webpush`'s
//! (it reads the subscriptions and the `vapid` setting through the kernel); the app keeps the table and removes
//! devices the plugin found unsubscribed.

use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

fn internal(e: impl std::fmt::Display) -> ApiError {
    tracing::error!("push: {e}");
    ApiError::internal()
}

pub async fn public_key(
    _: Authed,
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let v =
        crate::api::plugin_rpc(&s, &headers, crate::alert_sink::WEBPUSH, "key", json!({})).await?;
    Ok(Json(json!({"public_key": v["public_key"]})))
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
    crate::alert_sink::changed(&s, "push_subscriptions").await;
    Ok(Json(json!({"id": id, "label": label})))
}

pub async fn list(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    crate::alert_sink::sweep_gone_devices(&s).await;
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
    crate::alert_sink::changed(&s, "push_subscriptions").await;
    Ok(Json(json!({"ok": true})))
}

pub async fn test(
    _: Authed,
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let r = crate::api::plugin_rpc(
        &s,
        &headers,
        crate::alert_sink::WEBPUSH,
        "test",
        json!({"id": id, "text": "Test message: notifications work on this device."}),
    )
    .await;
    if let Err(e) = r {
        tracing::warn!("push device {id}: {}", e.message);
        crate::alert_sink::sweep_gone_devices(&s).await;
        if e.off {
            return Err(e.into());
        }
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "the push service did not accept the message",
        ));
    }
    Ok(Json(json!({"ok": true})))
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
