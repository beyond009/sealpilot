//! Test harness for the notify plugins: a test kernel with the app's `channels`, `push_subscriptions` and
//! `settings` tables (as migrations 0001 and 0004 create them), sealed rows, fake DNS and a fake transport, plus
//! a sender plugin with `notify:send`.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use sealpilot_kernel::adopt::SealOps;
use sealpilot_kernel::testing::{manifest_toml, test_kernel, FakeSealer, FnPlugin, TestKernel};
use sealpilot_kernel::{Ctx, Limits, Notification, NotifyLevel, NotifyReport, Plugin};
use serde_json::Value;
use tower::ServiceExt;

pub const SENDER: &str = "acme.alerts";

pub const HOSTS: &[&str] = &[
    "api.telegram.org",
    "discord.com",
    "qyapi.weixin.qq.com",
    "sctapi.ftqq.com",
    "www.pushplus.plus",
    "api.resend.com",
    "smtp.example.com",
    "fcm.googleapis.com",
    "updates.push.services.mozilla.com",
];

pub struct Harness {
    pub tk: TestKernel,
    sender: Arc<Mutex<Option<Ctx>>>,
}

fn sender_plugin(slot: Arc<Mutex<Option<Ctx>>>) -> Box<dyn Plugin> {
    FnPlugin::new(
        &manifest_toml(SENDER, "default = \"on\"\n[permissions]\nnotify = true"),
        move |ctx, _| {
            let slot = slot.clone();
            Box::pin(async move {
                *slot.lock().unwrap() = Some(ctx);
                Ok(())
            })
        },
    )
}

pub async fn start() -> Harness {
    start_with(|_| {}, sealpilot_plugin_notify_all::plugins()).await
}

/// A kernel with `plugins` and the sender. The app tables are created before any plugin starts.
pub async fn start_with(
    limits: impl FnOnce(&mut Limits),
    plugins: Vec<Box<dyn Plugin>>,
) -> Harness {
    let slot = Arc::new(Mutex::new(None));
    let mut b = test_kernel()
        .autostart(false)
        .limits(limits)
        .sealed_rows(Arc::new(FakeSealer))
        .plugin(sender_plugin(slot.clone()));
    for p in plugins {
        b = b.plugin(p);
    }
    let tk = b.start().await.unwrap();
    for sql in [
        "CREATE TABLE channels (id INTEGER PRIMARY KEY, kind TEXT NOT NULL, label TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1, secret TEXT NOT NULL, created_at INTEGER NOT NULL)",
        "CREATE TABLE push_subscriptions (id INTEGER PRIMARY KEY, endpoint_hash TEXT NOT NULL UNIQUE, label TEXT NOT NULL, secret TEXT NOT NULL, created_at INTEGER NOT NULL)",
        "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    ] {
        sqlx::query(sql).execute(tk.pool()).await.unwrap();
    }
    for h in HOSTS {
        tk.resolver.set(h, &["93.184.216.34"]);
    }
    Harness { tk, sender: slot }
}

impl Harness {
    /// Enables the sender and every registered notify plugin.
    pub async fn enable_all(&self) {
        for s in self.tk.status() {
            self.tk.enable(&s.id).await.unwrap();
        }
    }

    pub fn sender(&self) -> Ctx {
        self.sender.lock().unwrap().clone().expect("sender running")
    }

    /// Stores a channel the way the app's `add_channel` does: row first, then the sealed config bound to it.
    pub async fn add_channel(&self, label: &str, config: &Value) -> i64 {
        let kind = config["kind"].as_str().unwrap();
        let id = sqlx::query(
            "INSERT INTO channels (kind, label, secret, created_at) VALUES (?, ?, '', 1)",
        )
        .bind(kind)
        .bind(label)
        .execute(self.tk.pool())
        .await
        .unwrap()
        .last_insert_rowid();
        let sealed = FakeSealer
            .seal(&format!("channel:{id}"), config.to_string().as_bytes())
            .unwrap();
        sqlx::query("UPDATE channels SET secret = ? WHERE id = ?")
            .bind(sealed)
            .bind(id)
            .execute(self.tk.pool())
            .await
            .unwrap();
        id
    }

    /// Stores a browser subscription the way the app's `push::subscribe` does.
    pub async fn add_push(&self, label: &str, sub: &Value) -> i64 {
        let ep = sub["endpoint"].as_str().unwrap().to_string();
        let id = sqlx::query("INSERT INTO push_subscriptions (endpoint_hash, label, secret, created_at) VALUES (?, ?, '', 1)")
            .bind(ep)
            .bind(label)
            .execute(self.tk.pool())
            .await
            .unwrap()
            .last_insert_rowid();
        let sealed = FakeSealer
            .seal(&format!("push:{id}"), sub.to_string().as_bytes())
            .unwrap();
        sqlx::query("UPDATE push_subscriptions SET secret = ? WHERE id = ?")
            .bind(sealed)
            .bind(id)
            .execute(self.tk.pool())
            .await
            .unwrap();
        id
    }

    /// Every row of the app tables, sealed values included: to prove nothing changed.
    pub async fn app_rows(&self) -> Vec<String> {
        let mut out: Vec<String> = sqlx::query_as::<_, (i64, String, String, i64, String, i64)>(
            "SELECT id, kind, label, enabled, secret, created_at FROM channels ORDER BY id",
        )
        .fetch_all(self.tk.pool())
        .await
        .unwrap()
        .into_iter()
        .map(|r| format!("{r:?}"))
        .collect();
        out.extend(
            sqlx::query_as::<_, (i64, String, String, String)>(
                "SELECT id, endpoint_hash, label, secret FROM push_subscriptions ORDER BY id",
            )
            .fetch_all(self.tk.pool())
            .await
            .unwrap()
            .into_iter()
            .map(|r| format!("{r:?}")),
        );
        out
    }

    /// Sends through the kernel Notifier, as a plugin with `notify:send`.
    pub async fn notify(&self, title: &str, body: &str) -> anyhow::Result<NotifyReport> {
        self.sender()
            .notify()
            .send(Notification {
                title: title.into(),
                body: body.into(),
                level: NotifyLevel::Alert,
                url: None,
                plugin: String::new(),
            })
            .await
    }

    /// The notify services that are live, by name.
    pub fn services(&self) -> Vec<String> {
        self.tk
            .services()
            .into_iter()
            .filter(|s| s.kind == "notify")
            .map(|s| s.name)
            .collect()
    }

    /// Calls a plugin route through the kernel router.
    pub async fn rpc(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .body(match body {
                Some(b) => Body::from(b.to_string()),
                None => Body::empty(),
            })
            .unwrap();
        let resp = self.tk.router().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes)
                .unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into())),
        )
    }
}

/// Test secrets: shaped like the real thing where it matters, but not matching the repository's leak patterns.
pub const TG_TOKEN: &str = "424242:test-bot-token-xyz";
pub const DISCORD_URL: &str = "https://discord.com/api/webhooks/77/test-hook-secret";
pub const WECOM_URL: &str = "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=test-wecom-key";
pub const SC_KEY: &str = "SCTtestsendkey77";
pub const PP_TOKEN: &str = "pushplus-test-token-77";
pub const RESEND_KEY: &str = "re_test_resend_key_77";
pub const SMTP_PASS: &str = "smtp-test-password-77";

pub fn all_secrets() -> Vec<&'static str> {
    vec![
        TG_TOKEN,
        "test-bot-token-xyz",
        "test-hook-secret",
        "test-wecom-key",
        SC_KEY,
        PP_TOKEN,
        RESEND_KEY,
        SMTP_PASS,
    ]
}

pub fn configs() -> Vec<Value> {
    use serde_json::json;
    vec![
        json!({"kind": "telegram", "bot_token": TG_TOKEN, "chat_id": "-100123"}),
        json!({"kind": "discord", "webhook_url": DISCORD_URL}),
        json!({"kind": "wecom", "webhook_url": WECOM_URL}),
        json!({"kind": "serverchan", "send_key": SC_KEY}),
        json!({"kind": "pushplus", "token": PP_TOKEN}),
        json!({"kind": "resend", "api_key": RESEND_KEY, "from": "SealPilot <alerts@example.com>", "to": "me@example.com; you@example.com"}),
        json!({"kind": "email", "smtp_host": "smtp.example.com", "smtp_port": "587", "username": "me@example.com", "password": SMTP_PASS, "from": "alerts@example.com", "to": "me@example.com"}),
    ]
}

/// A browser's subscription and the keys to read what is pushed to it.
pub struct Browser {
    pub secret: web_push_native::p256::SecretKey,
    pub auth: [u8; 16],
    pub sub: Value,
}

pub fn browser(endpoint: &str, seed: u8) -> Browser {
    use base64ct::{Base64UrlUnpadded, Encoding};
    use web_push_native::p256;
    use web_push_native::p256::elliptic_curve::sec1::ToSec1Point;
    let secret = p256::SecretKey::from_bytes(&[seed; 32].into()).unwrap();
    let auth: [u8; 16] = *b"0123456789abcdef";
    let sub = serde_json::json!({
        "endpoint": endpoint,
        "expirationTime": null,
        "keys": {
            "p256dh": Base64UrlUnpadded::encode_string(&secret.public_key().to_sec1_point(false).to_bytes()),
            "auth": Base64UrlUnpadded::encode_string(&auth),
        }
    });
    Browser { secret, auth, sub }
}
