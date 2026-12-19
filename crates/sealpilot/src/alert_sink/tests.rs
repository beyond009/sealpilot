//! Migration test for the `notify.*` wiring: a database with channels, a browser subscription and a VAPID key
//! stored the way the app stored them before (sealed with the app's sealer, contexts `channel:<id>`,
//! `push:<id>`, `vapid`) delivers through the plugins with exactly the payloads the app's own sender produced,
//! with no re-setup. Every request goes to the kernel's fake transport and fake SMTP.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use sealpilot_kernel::testing::{eventually, FakeSmtp, FakeTransport, Reply};
use sealpilot_kernel::NotifyChannel;
use sealpilot_notify::{email_message, format, http_request, ChannelConfig, Vapid};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::{crypto, AppState};

const TG_TOKEN: &str = "424242:test-bot-token-xyz";
const DISCORD_URL: &str = "https://discord.com/api/webhooks/77/test-hook-secret";
const WECOM_URL: &str = "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=test-wecom-key";
const SC_KEY: &str = "SCTtestsendkey77";
const PP_TOKEN: &str = "pushplus-test-token-77";
const RESEND_KEY: &str = "re_test_resend_key_77";
const SMTP_PASS: &str = "smtp-test-password-77";
const ENDPOINT: &str = "https://fcm.googleapis.com/fcm/send/device-1";
const GONE_ENDPOINT: &str = "https://updates.push.services.mozilla.com/wpush/v2/gone";

fn configs() -> Vec<Value> {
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

fn secrets() -> Vec<&'static str> {
    vec![
        "test-bot-token-xyz",
        "test-hook-secret",
        "test-wecom-key",
        SC_KEY,
        PP_TOKEN,
        RESEND_KEY,
        SMTP_PASS,
    ]
}

struct Browser {
    secret: web_push_native::p256::SecretKey,
    auth: [u8; 16],
    sub: Value,
}

fn browser(endpoint: &str, seed: u8) -> Browser {
    use base64ct::{Base64UrlUnpadded, Encoding};
    use web_push_native::p256;
    use web_push_native::p256::elliptic_curve::sec1::ToSec1Point;
    let secret = p256::SecretKey::from_bytes(&[seed; 32].into()).unwrap();
    let auth: [u8; 16] = *b"0123456789abcdef";
    let sub = json!({
        "endpoint": endpoint,
        "expirationTime": null,
        "keys": {
            "p256dh": Base64UrlUnpadded::encode_string(&secret.public_key().to_sec1_point(false).to_bytes()),
            "auth": Base64UrlUnpadded::encode_string(&auth),
        }
    });
    Browser { secret, auth, sub }
}

const KEY: [u8; 32] = [7; 32];

/// A database as the app left it before the wiring: the rows are written with the app's sealer exactly as the
/// old `add_channel`, `push::subscribe` and `push::vapid` wrote them.
struct Seeded {
    channels: Vec<(i64, ChannelConfig)>,
    disabled: i64,
    push: i64,
    gone: i64,
    browser: Browser,
    vapid_public: String,
}

async fn seed(db: &sqlx::SqlitePool) -> Seeded {
    let sealer = crypto::Sealer::new(&KEY);
    let mut channels = Vec::new();
    let add = |cfg: ChannelConfig, enabled: bool| {
        let sealer = &sealer;
        async move {
            let plain = serde_json::to_vec(&cfg).unwrap();
            let id = sqlx::query(
                "INSERT INTO channels (kind, label, enabled, secret, created_at) VALUES (?, ?, ?, '', 1)",
            )
            .bind(cfg.kind())
            .bind(format!("my {}", cfg.kind()))
            .bind(enabled)
            .execute(db)
            .await
            .unwrap()
            .last_insert_rowid();
            let sealed = sealer.seal(&format!("channel:{id}"), &plain).unwrap();
            sqlx::query("UPDATE channels SET secret = ? WHERE id = ?")
                .bind(sealed)
                .bind(id)
                .execute(db)
                .await
                .unwrap();
            (id, cfg)
        }
    };
    for c in configs() {
        let cfg: ChannelConfig = serde_json::from_value(c).unwrap();
        channels.push(add(cfg, true).await);
    }
    // A switched-off channel stays off.
    let off: ChannelConfig = serde_json::from_value(
        json!({"kind": "discord", "webhook_url": "https://discord.com/api/webhooks/1/off-hook"}),
    )
    .unwrap();
    let (disabled, _) = add(off, false).await;

    let sub = |b: &Value| {
        let sealer = &sealer;
        let b = b.clone();
        async move {
            let hash = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(
                b["endpoint"].as_str().unwrap().as_bytes(),
            ));
            let id = sqlx::query("INSERT INTO push_subscriptions (endpoint_hash, label, secret, created_at) VALUES (?, 'phone', '', 1)")
                .bind(hash)
                .execute(db)
                .await
                .unwrap()
                .last_insert_rowid();
            let sealed = sealer
                .seal(&format!("push:{id}"), b.to_string().as_bytes())
                .unwrap();
            sqlx::query("UPDATE push_subscriptions SET secret = ? WHERE id = ?")
                .bind(sealed)
                .bind(id)
                .execute(db)
                .await
                .unwrap();
            id
        }
    };
    let browser = browser(ENDPOINT, 7);
    let push = sub(&browser.sub).await;
    let gone = sub(&self::browser(GONE_ENDPOINT, 8).sub).await;

    let k = Vapid::generate();
    sqlx::query("INSERT INTO settings (key, value) VALUES ('vapid', ?)")
        .bind(sealer.seal("vapid", &k.to_bytes()).unwrap())
        .execute(db)
        .await
        .unwrap();
    Seeded {
        channels,
        disabled,
        push,
        gone,
        browser,
        vapid_public: k.public_key(),
    }
}

struct App {
    state: Arc<AppState>,
    router: axum::Router,
    transport: Arc<FakeTransport>,
    smtp: Arc<FakeSmtp>,
    seeded: Seeded,
    _dir: tempfile::TempDir,
}

async fn start() -> App {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::open_db(&dir.path().join("t.db")).await.unwrap();
    let seeded = seed(&db).await;
    let (transport, smtp) = crate::plug::tests_net::fake_notify_net();
    let state = crate::build_state(
        db,
        crypto::Sealer::new(&KEY),
        false,
        Some("tok".into()),
        dir.path().to_path_buf(),
    )
    .await
    .unwrap();
    crate::plug::ready(&state).await;
    let router = crate::router(state.clone());
    App {
        state,
        router,
        transport,
        smtp,
        seeded,
        _dir: dir,
    }
}

impl App {
    fn services(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .state
            .kernel
            .services_of::<dyn NotifyChannel>()
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        v.sort();
        v
    }

    async fn wait_for(&self, want: &[String]) {
        let mut want = want.to_vec();
        want.sort();
        assert!(
            eventually(Duration::from_secs(5), || self.services() == want).await,
            "services {:?}, want {want:?}",
            self.services()
        );
    }

    fn expected(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .seeded
            .channels
            .iter()
            .map(|(id, c)| format!("notify.{}:{id}", c.kind()))
            .collect();
        v.push(format!("notify.webpush:{}", self.seeded.push));
        v.push(format!("notify.webpush:{}", self.seeded.gone));
        v
    }

    async fn call(
        &self,
        method: &str,
        uri: &str,
        body: Value,
        cookie: Option<&str>,
    ) -> (StatusCode, Value, Option<String>) {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(c) = cookie {
            req = req.header("cookie", c);
        }
        let res = self
            .router
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let set_cookie = res
            .headers()
            .get("set-cookie")
            .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_string());
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            set_cookie,
        )
    }

    async fn login(&self) -> String {
        let (_, _, c) = self
            .call(
                "POST",
                "/api/setup",
                json!({"setup_token": "tok", "password": "long enough pw"}),
                None,
            )
            .await;
        c.unwrap()
    }
}

fn host_of(url: &str) -> String {
    url.split("://")
        .nth(1)
        .unwrap()
        .split(['/', '?'])
        .next()
        .unwrap()
        .to_string()
}

fn strip_volatile(m: &[u8]) -> String {
    String::from_utf8_lossy(m)
        .lines()
        .filter(|l| !l.starts_with("Date: ") && !l.starts_with("Message-ID: "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every request the HTTP kinds sent equals what the app's old sender (`sealpilot_notify::http_request`) built
/// for the same stored config and message.
fn assert_http_payloads(a: &App, title: &str, text: &str) {
    for (id, cfg) in &a.seeded.channels {
        let Some(want) = http_request(cfg, title, text) else {
            continue;
        };
        let host = host_of(&want.url);
        let got = a.transport.sent_to(&host);
        assert_eq!(got.len(), 1, "channel {id} ({host}): {got:?}");
        let got = &got[0];
        assert_eq!(got.method, want.method, "{host}");
        assert_eq!(got.url, want.url, "{host}");
        for (k, v) in &want.headers {
            assert_eq!(got.header(k), Some(v.as_str()), "{host} header {k}");
        }
        assert_eq!(got.body, want.body, "{host} body, byte for byte");
    }
}

#[tokio::test]
async fn stored_channels_deliver_through_their_plugins_with_the_same_payloads() {
    let a = start().await;
    // Every enabled row has a service; the switched-off channel has none.
    a.wait_for(&a.expected()).await;
    assert!(!a
        .services()
        .contains(&format!("notify.discord:{}", a.seeded.disabled)));

    a.transport.reply(
        "updates.push.services.mozilla.com",
        Reply {
            status: 410,
            body: String::new(),
            ..Default::default()
        },
    );
    let title = "SealPilot";
    let text = "交易提醒：BTC 多单浮亏超过上限 & <check> ".repeat(300);
    let n = super::deliver(&a.state, title, &text).await;
    // Seven channels and the device still subscribed, as the old deliver counted.
    assert_eq!(n, 8);

    assert_http_payloads(&a, title, &text);
    assert!(
        a.transport
            .sent()
            .iter()
            .all(|s| !s.url.contains("off-hook")),
        "the switched-off channel got nothing"
    );

    // Email: the stored SMTP server, user and password; the same message.
    let sent = a.smtp.sent();
    assert_eq!(sent.len(), 1);
    let s = &sent[0];
    assert_eq!(
        (s.host.as_str(), s.port, s.implicit_tls),
        ("smtp.example.com", 587, false)
    );
    assert_eq!(s.username, "me@example.com");
    assert_eq!(
        s.password, SMTP_PASS,
        "the stored password, opened by the app's sealer"
    );
    let want = email_message("alerts@example.com", "me@example.com", title, &text).unwrap();
    assert_eq!(
        strip_volatile(&s.message),
        strip_volatile(&want.formatted())
    );

    // Browser push: the stored subscription and the stored VAPID key; the same payload.
    let pushed = a.transport.sent_to("fcm.googleapis.com");
    assert_eq!(pushed.len(), 1);
    let p = &pushed[0];
    assert_eq!(p.url, ENDPOINT);
    let authz = p.header("authorization").unwrap();
    assert!(
        authz.contains(&format!("k={}", a.seeded.vapid_public)),
        "signed with the key browsers subscribed with: {authz}"
    );
    let plain = web_push_native::decrypt(
        p.body.clone(),
        &a.seeded.browser.secret,
        &a.seeded.browser.auth,
    )
    .unwrap();
    let got: Value = serde_json::from_slice(&plain).unwrap();
    let want: Value = serde_json::from_str(&format::push_payload(title, &text)).unwrap();
    assert_eq!(got, want);

    // The device whose browser unsubscribed is removed by the app, as before.
    let left: Vec<i64> = sqlx::query_scalar("SELECT id FROM push_subscriptions ORDER BY id")
        .fetch_all(&a.state.db)
        .await
        .unwrap();
    assert_eq!(left, vec![a.seeded.push]);
    let mut want = a.expected();
    want.retain(|n| n != &format!("notify.webpush:{}", a.seeded.gone));
    a.wait_for(&want).await;

    // The app tables are untouched by the plugins: the rows are still sealed the old way.
    let sealer = crypto::Sealer::new(&KEY);
    for (id, cfg) in &a.seeded.channels {
        let sealed: String = sqlx::query_scalar("SELECT secret FROM channels WHERE id = ?")
            .bind(id)
            .fetch_one(&a.state.db)
            .await
            .unwrap();
        let back: ChannelConfig =
            serde_json::from_slice(&sealer.open(&format!("channel:{id}"), &sealed).unwrap())
                .unwrap();
        assert_eq!(back.kind(), cfg.kind());
    }
}

#[tokio::test]
async fn disabling_one_kind_stops_that_kind_only() {
    let a = start().await;
    a.wait_for(&a.expected()).await;
    a.state.kernel.disable("notify.telegram").await.unwrap();
    a.state.kernel.disable("notify.email").await.unwrap();
    let mut want = a.expected();
    want.retain(|n| !n.starts_with("notify.telegram:") && !n.starts_with("notify.email:"));
    a.wait_for(&want).await;
    let n = super::deliver(&a.state, "SealPilot", "only some").await;
    assert_eq!(n, want.len());
    assert!(a.transport.sent_to("api.telegram.org").is_empty());
    assert!(a.smtp.sent().is_empty());
    for host in [
        "discord.com",
        "qyapi.weixin.qq.com",
        "sctapi.ftqq.com",
        "www.pushplus.plus",
        "api.resend.com",
        "fcm.googleapis.com",
    ] {
        assert_eq!(a.transport.sent_to(host).len(), 1, "{host}");
    }
    // Turned back on, the kind delivers again with no re-setup.
    a.state.kernel.enable("notify.telegram").await.unwrap();
    a.transport.clear();
    let mut want2 = want.clone();
    want2.extend(
        a.seeded
            .channels
            .iter()
            .filter(|(_, c)| c.kind() == "telegram")
            .map(|(id, _)| format!("notify.telegram:{id}")),
    );
    a.wait_for(&want2).await;
    super::deliver(&a.state, "SealPilot", "again").await;
    assert_eq!(a.transport.sent_to("api.telegram.org").len(), 1);

    // The Channels page answers that the kind is off instead of testing it.
    let c = a.login().await;
    let email = a
        .seeded
        .channels
        .iter()
        .find(|(_, c)| c.kind() == "email")
        .unwrap()
        .0;
    let (st, v, _) = a
        .call(
            "POST",
            &format!("/api/channels/{email}/test"),
            json!({}),
            Some(&c),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"], "the notify.email plugin is off");
}

#[tokio::test]
async fn channels_and_push_routes_go_through_the_plugins() {
    let a = start().await;
    a.wait_for(&a.expected()).await;
    let c = a.login().await;

    // Testing a stored channel: the plugin's test message, through the kernel.
    let (tg, cfg) = a.seeded.channels[0].clone();
    let (st, v, _) = a
        .call(
            "POST",
            &format!("/api/channels/{tg}/test"),
            json!({}),
            Some(&c),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let want = http_request(&cfg, "SealPilot", "Test message: this channel works.").unwrap();
    assert_eq!(a.transport.sent_to("api.telegram.org")[0].body, want.body);
    let (st, _, _) = a
        .call("POST", "/api/channels/9999/test", json!({}), Some(&c))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Adding: refused by the service, nothing is kept.
    a.transport.clear();
    a.transport.reply(
        "discord.com",
        Reply {
            status: 401,
            body: r#"{"message":"bad token"}"#.into(),
            ..Default::default()
        },
    );
    let new = json!({"kind": "discord", "webhook_url": "https://discord.com/api/webhooks/5/NEW-SECRET-TOKEN"});
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM channels")
        .fetch_one(&a.state.db)
        .await
        .unwrap();
    let (st, v, _) = a
        .call("POST", "/api/channels", json!({"config": new}), Some(&c))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let e = v["error"].as_str().unwrap();
    assert!(
        e.starts_with("the test message did not go through, so nothing was saved: ")
            && e.contains("bad token"),
        "{v}"
    );
    assert!(!e.contains("NEW-SECRET-TOKEN"), "{v}");
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM channels")
        .fetch_one(&a.state.db)
        .await
        .unwrap();
    assert_eq!(after, before);

    // Accepted: kept, enabled, sealed, live at once; the welcome text went out.
    a.transport.reply("discord.com", Reply::default());
    let (st, v, _) = a
        .call(
            "POST",
            "/api/channels",
            json!({"config": new, "label": "desk"}),
            Some(&c),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let id = v["id"].as_i64().unwrap();
    let welcome = a.transport.sent_to("discord.com").pop().unwrap();
    let cfg: ChannelConfig = serde_json::from_value(new.clone()).unwrap();
    let want = http_request(
        &cfg,
        "SealPilot",
        "SealPilot is connected: alerts will arrive here.",
    )
    .unwrap();
    assert_eq!(welcome.body, want.body);
    let (enabled, sealed): (i64, String) =
        sqlx::query_as("SELECT enabled, secret FROM channels WHERE id = ?")
            .bind(id)
            .fetch_one(&a.state.db)
            .await
            .unwrap();
    assert_eq!(enabled, 1);
    assert!(!sealed.contains("NEW-SECRET-TOKEN"));
    let mut want = a.expected();
    want.push(format!("notify.discord:{id}"));
    a.wait_for(&want).await;
    let (_, list, _) = a.call("GET", "/api/channels", json!({}), Some(&c)).await;
    assert!(!list.to_string().contains("SECRET"), "{list}");
    assert_eq!(list.as_array().unwrap().len() as i64, after + 1);

    // Switching off and deleting take effect at once (adopted.changed@1).
    let (st, _, _) = a
        .call(
            "PATCH",
            &format!("/api/channels/{id}"),
            json!({"enabled": false}),
            Some(&c),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    a.wait_for(&a.expected()).await;
    let (st, _, _) = a
        .call(
            "DELETE",
            &format!("/api/channels/{id}"),
            json!({}),
            Some(&c),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Telegram lookup through the plugin.
    a.transport.reply(
        "api.telegram.org",
        Reply {
            status: 200,
            body: r#"{"ok":true,"result":{"username":"sp_bot"}}"#.into(),
            ..Default::default()
        },
    );
    let (st, v, _) = a
        .call(
            "POST",
            "/api/channels/telegram-lookup",
            json!({"bot_token": "111:lookup-token"}),
            Some(&c),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["bot"], "sp_bot");
    assert!(v["chats"].is_array());
    let (st, v, _) = a
        .call(
            "POST",
            "/api/channels/telegram-lookup",
            json!({"bot_token": "a/b"}),
            Some(&c),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"], "that does not look like a bot token");

    // Browser push: the stored key, and a test to one device.
    let (st, v, _) = a.call("GET", "/api/push/key", json!({}), Some(&c)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["public_key"], a.seeded.vapid_public.as_str());
    a.transport.clear();
    let (st, v, _) = a
        .call(
            "POST",
            &format!("/api/push/{}/test", a.seeded.push),
            json!({}),
            Some(&c),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let p = a.transport.sent_to("fcm.googleapis.com").pop().unwrap();
    let plain = web_push_native::decrypt(
        p.body.clone(),
        &a.seeded.browser.secret,
        &a.seeded.browser.auth,
    )
    .unwrap();
    let got: Value = serde_json::from_slice(&plain).unwrap();
    let want: Value = serde_json::from_str(&format::push_payload(
        "SealPilot",
        "Test message: notifications work on this device.",
    ))
    .unwrap();
    assert_eq!(got, want);

    // A device whose browser unsubscribed: the test fails as before and the device is removed.
    a.transport.reply(
        "updates.push.services.mozilla.com",
        Reply {
            status: 410,
            body: String::new(),
            ..Default::default()
        },
    );
    let (st, v, _) = a
        .call(
            "POST",
            &format!("/api/push/{}/test", a.seeded.gone),
            json!({}),
            Some(&c),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    assert_eq!(v["error"], "the push service did not accept the message");
    let (_, list, _) = a.call("GET", "/api/push", json!({}), Some(&c)).await;
    let ids: Vec<i64> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![a.seeded.push]);

    // No secret reached a response, the audit log or the logs-free plugin tables.
    let audit = a.state.kernel.audit_log(None, 1000).await.unwrap();
    let audit = format!("{audit:?}");
    for s in secrets() {
        assert!(!audit.contains(s), "audit has {s}");
    }
}
