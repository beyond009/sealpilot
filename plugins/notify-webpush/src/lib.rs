//! `notify.webpush`: browser push (Web Push with VAPID).
//!
//! Adopts `push_subscriptions` (one service per subscribed device, `notify.webpush:<id>`) and the `vapid` row of
//! `settings` (the server key). The kernel loads the subscription, encrypts the payload to the browser's key,
//! signs the VAPID token and posts to the endpoint; the plugin sees neither the endpoint, the browser keys nor
//! the server key.
//!
//! The adopted tables are read-only: a device that unsubscribed (404/410) is recorded in the plugin's own
//! `p_notify_webpush__gone` and left out from then on; the app may delete those rows (see the wiring note).
//!
//! Routes: `GET rpc/key` (the public key for `pushManager.subscribe`, created on first use) and `POST rpc/test`.

use std::collections::HashSet;
use std::sync::Arc;

use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use notify_common::kernel::adopt::adopted_ref;
use notify_common::kernel::{
    self, AdoptedRow, BoxFuture, Ctx, EgressRequest, Manifest, Migration, Plugin, Result,
    SecretPlacement, SecretRef,
};
use notify_common::notify::format;
use notify_common::{key_json, rpc_error, ChannelPlugin, Fields, Kind, SendArgs, State};
use serde_json::{json, Value};

/// Push services ask for a contact; this one points nowhere and identifies nobody.
pub const CONTACT: &str = "mailto:noreply@sealpilot.invalid";

/// The server's VAPID key.
pub fn vapid_ref() -> SecretRef {
    adopted_ref("settings", "vapid", None)
}

pub struct WebPush;

impl Kind for WebPush {
    fn manifest(&self) -> &'static Manifest {
        kernel::manifest!("plugin.toml")
    }

    fn table(&self) -> &'static str {
        "push_subscriptions"
    }

    fn wanted(&self, _row: &AdoptedRow) -> bool {
        true
    }

    fn migrations(&self, prefix: &str) -> Vec<Migration> {
        vec![Migration::new(
            2,
            "gone",
            format!("CREATE TABLE {prefix}gone (\n    sub_id INTEGER PRIMARY KEY,\n    at     INTEGER NOT NULL\n);"),
        )]
    }

    fn skip<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<HashSet<String>>> {
        Box::pin(async move {
            let db = ctx.db();
            let rows = db
                .fetch_all(&format!("SELECT sub_id FROM {}gone", db.prefix()), &[])
                .await?;
            Ok(rows
                .iter()
                .filter_map(|r| {
                    r.get("sub_id")
                        .and_then(Value::as_i64)
                        .map(|n| n.to_string())
                })
                .collect())
        })
    }

    fn send<'a>(&'a self, a: SendArgs<'a>) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let Fields::Stored { adopted, id, .. } = a.fields else {
                anyhow::bail!("push devices are tested by id");
            };
            // The key is created on first use, as the app did.
            a.ctx.vault().webpush_public_key(&vapid_ref()).await?;
            let title = if a.title.is_empty() {
                format::APP
            } else {
                a.title
            };
            let req = EgressRequest::post("")
                .body(format::push_payload(title, a.text))
                .with_secret(
                    adopted.secret(id, None),
                    SecretPlacement::WebPush {
                        vapid: vapid_ref(),
                        contact: CONTACT.into(),
                    },
                );
            let r = a.ctx.http().send(req).await?;
            match r.status {
                200..=299 => Ok(()),
                404 | 410 => {
                    let db = a.ctx.db();
                    db.execute(
                        &format!(
                            "INSERT OR REPLACE INTO {}gone (sub_id, at) VALUES (?, ?)",
                            db.prefix()
                        ),
                        &[key_json(id), json!(now_ms())],
                    )
                    .await?;
                    anyhow::bail!("the browser unsubscribed; the device is left out from now on")
                }
                s => anyhow::bail!("push service answered HTTP {s}"),
            }
        })
    }

    fn routes(&self, state: Arc<State<Self>>) -> Router {
        Router::new().route(
            "/rpc/key",
            get(move || {
                let st = state.clone();
                async move {
                    match st.ctx.vault().webpush_public_key(&vapid_ref()).await {
                        Ok(k) => (StatusCode::OK, Json(json!({"public_key": k}))),
                        Err(e) => rpc_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
                    }
                }
            }),
        )
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// The plugin, for an explicit plugin list (`KernelConfig::plugins`).
pub fn plugin() -> Box<dyn Plugin> {
    ChannelPlugin::boxed(WebPush)
}

kernel::builtin!(plugin);

#[cfg(test)]
mod tests {
    notify_common::kernel::assert_manifest!("plugin.toml");
}
