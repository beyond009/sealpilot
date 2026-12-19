//! `notify.telegram`: Telegram bots. The bot token goes into the URL path (`/bot<token>/sendMessage`), placed by
//! the kernel; the chat id is a public field of the channel.
//!
//! `POST rpc/lookup {"bot_token": "…"}` helps with setup: the bot's name and the chats that wrote to it. The token
//! typed into the form is handed to the kernel at once ([`kernel::HeldSecret`]) and attached like a stored one.

use std::sync::Arc;

use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use notify_common::kernel::{
    self, BoxFuture, Ctx, EgressRequest, Manifest, Plugin, Result, SecretPlacement,
};
use notify_common::notify::{format, telegram_chats};
use notify_common::{post_checked, rpc_error, ChannelPlugin, Kind, SendArgs, State};
use serde_json::{json, Value};

pub struct Telegram;

impl Kind for Telegram {
    fn manifest(&self) -> &'static Manifest {
        kernel::manifest!("plugin.toml")
    }

    fn extra_schema(&self) -> Value {
        json!({
            "silent": {"type": "boolean", "default": false, "title": "Deliver without a notification sound"},
        })
    }

    fn send<'a>(&'a self, a: SendArgs<'a>) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let mut body = format::telegram_body(&a.fields.public("chat_id")?, a.title, a.text);
            if a.config.flag("silent") {
                body["disable_notification"] = json!(true);
            }
            let req = EgressRequest::post(format::TELEGRAM_SEND)
                .json(&body)?
                .with_secret(a.fields.secret("bot_token")?, SecretPlacement::PathSegment);
            post_checked(a.ctx, "telegram", req).await
        })
    }

    fn routes(&self, state: Arc<State<Self>>) -> Router {
        Router::new().route(
            "/rpc/lookup",
            post(move |Json(b): Json<Value>| {
                let st = state.clone();
                async move {
                    let token = b.get("bot_token").and_then(Value::as_str).unwrap_or("");
                    match lookup(&st.ctx, token).await {
                        Ok(v) => (StatusCode::OK, Json(v)),
                        Err(e) => rpc_error(StatusCode::BAD_REQUEST, format!("{e:#}")),
                    }
                }
            }),
        )
    }
}

/// The bot's username and the chats that wrote to it recently (Telegram keeps updates for 24 hours).
pub async fn lookup(ctx: &Ctx, bot_token: &str) -> Result<Value> {
    let token = bot_token.trim();
    if token.is_empty() || token.contains('/') {
        anyhow::bail!("that does not look like a bot token");
    }
    let held = ctx.vault().hold(token.as_bytes().to_vec());
    let get = |method: &str| {
        EgressRequest::get(format!("https://api.telegram.org/bot{{secret}}/{method}"))
            .with_secret(held.secret_ref(), SecretPlacement::PathSegment)
    };
    let me: Value = ctx.http().send(get("getMe")).await?.json()?;
    if me.get("ok").and_then(Value::as_bool) != Some(true) {
        anyhow::bail!(
            "{}",
            me.get("description")
                .and_then(Value::as_str)
                .unwrap_or("Telegram rejected the token")
        );
    }
    let username = me
        .pointer("/result/username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let up: Value = ctx
        .http()
        .send(get("getUpdates?limit=100&allowed_updates=%5B%22message%22%2C%22channel_post%22%2C%22my_chat_member%22%5D"))
        .await?
        .json()?;
    Ok(json!({"bot": username, "chats": telegram_chats(&up)}))
}

/// The plugin, for an explicit plugin list (`KernelConfig::plugins`).
pub fn plugin() -> Box<dyn Plugin> {
    ChannelPlugin::boxed(Telegram)
}

kernel::builtin!(plugin);

#[cfg(test)]
mod tests {
    notify_common::kernel::assert_manifest!("plugin.toml");
}
