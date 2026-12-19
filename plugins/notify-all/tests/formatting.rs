//! Each plugin puts on the wire exactly what `sealpilot-notify` (the app's current sender) produces for the same
//! channel and message, with the kernel attaching the secret.

mod support;

use sealpilot_notify::{email_message, http_request, ChannelConfig};
use serde_json::{json, Value};
use support::*;

const TITLE: &str = "SealPilot";

fn long_text() -> String {
    // Over every per-kind limit, with multi-byte characters, so truncation is compared too.
    "交易提醒：BTC 多单浮亏超过上限 & <check> ".repeat(300)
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

#[tokio::test]
async fn http_kinds_match_the_app_sender() {
    let h = start().await;
    let mut ids = Vec::new();
    for c in configs() {
        ids.push((h.add_channel("x", &c).await, c));
    }
    h.enable_all().await;
    for text in [long_text(), "short".to_string(), String::new()] {
        for title in [TITLE, ""] {
            h.tk.transport.clear();
            let report = h.notify(title, &text).await.unwrap();
            assert!(report.failed.is_empty(), "{:?}", report.failed);
            for (_, c) in &ids {
                let cfg: ChannelConfig = serde_json::from_value(c.clone()).unwrap();
                let Some(want) = http_request(&cfg, title, &text) else {
                    continue;
                };
                let host = host_of(&want.url);
                let got = h.tk.transport.sent_to(&host);
                assert_eq!(got.len(), 1, "{host}");
                let got = &got[0];
                assert_eq!(got.method, want.method);
                assert_eq!(got.url, want.url, "{host}");
                for (k, v) in &want.headers {
                    assert_eq!(got.header(k), Some(v.as_str()), "{host} header {k}");
                }
                let ct = got.header("content-type").unwrap_or("");
                if ct.starts_with("application/json") {
                    let want_v: Value = serde_json::from_slice(&want.body).unwrap();
                    assert_eq!(got.json(), want_v, "{host} body");
                } else {
                    assert_eq!(got.body, want.body, "{host} body");
                }
            }
        }
    }
}

fn strip_volatile(m: &[u8]) -> String {
    String::from_utf8_lossy(m)
        .lines()
        .filter(|l| !l.starts_with("Date: ") && !l.starts_with("Message-ID: "))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn email_matches_the_app_sender_and_uses_the_row_server() {
    let h = start().await;
    let c = configs()
        .into_iter()
        .find(|c| c["kind"] == "email")
        .unwrap();
    h.add_channel("mail", &c).await;
    h.enable_all().await;
    let text = long_text();
    h.notify(TITLE, &text).await.unwrap();
    let sent = h.tk.smtp.sent();
    assert_eq!(sent.len(), 1);
    let s = &sent[0];
    assert_eq!(
        (s.host.as_str(), s.port, s.implicit_tls),
        ("smtp.example.com", 587, false)
    );
    assert_eq!(s.username, "me@example.com");
    assert_eq!(
        s.password, SMTP_PASS,
        "the kernel attached the stored password"
    );
    let want = email_message("alerts@example.com", "me@example.com", TITLE, &text).unwrap();
    assert_eq!(
        strip_volatile(&s.message),
        strip_volatile(&want.formatted())
    );
    assert_eq!(s.envelope_to, vec!["me@example.com".to_string()]);
    // An empty title falls back to the app name, as before.
    h.notify("", "x").await.unwrap();
    let last = h.tk.smtp.sent().pop().unwrap();
    assert!(String::from_utf8_lossy(&last.message).contains("Subject: SealPilot"));
}

#[tokio::test]
async fn webpush_payload_matches_and_decrypts_on_the_device() {
    let h = start().await;
    let b = browser("https://fcm.googleapis.com/fcm/send/device-1", 7);
    let id = h.add_push("phone", &b.sub).await;
    h.enable_all().await;
    let (st, key) = h.rpc("GET", "/api/p/notify.webpush/rpc/key", None).await;
    assert_eq!(st, 200, "{key}");
    let public_key = key["public_key"].as_str().unwrap().to_string();
    assert_eq!(public_key.len(), 87);
    let (_, again) = h.rpc("GET", "/api/p/notify.webpush/rpc/key", None).await;
    assert_eq!(again["public_key"], public_key, "the key is created once");
    // The key is stored sealed in the app's settings row, as before.
    let stored: String = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'vapid'")
        .fetch_one(h.tk.pool())
        .await
        .unwrap();
    assert!(stored.starts_with("t1."));

    let text = long_text();
    let report = h.notify(TITLE, &text).await.unwrap();
    assert_eq!(report.delivered, vec![format!("notify.webpush:{id}")]);
    let sent = h.tk.transport.sent_to("fcm.googleapis.com");
    assert_eq!(sent.len(), 1);
    let s = &sent[0];
    assert_eq!(s.url, "https://fcm.googleapis.com/fcm/send/device-1");
    assert_eq!(s.header("content-encoding"), Some("aes128gcm"));
    let authz = s.header("authorization").unwrap();
    assert!(
        authz.starts_with("vapid t=") && authz.contains(&format!("k={public_key}")),
        "{authz}"
    );
    let plain = web_push_native::decrypt(s.body.clone(), &b.secret, &b.auth).unwrap();
    let got: Value = serde_json::from_slice(&plain).unwrap();
    let want: Value =
        serde_json::from_str(&sealpilot_notify::format::push_payload(TITLE, &text)).unwrap();
    assert_eq!(got, want);
}

#[tokio::test]
async fn webpush_device_that_unsubscribed_is_left_out_without_touching_the_row() {
    let h = start().await;
    let gone = browser("https://updates.push.services.mozilla.com/wpush/v2/gone", 8);
    let ok = browser("https://fcm.googleapis.com/fcm/send/ok", 9);
    let gone_id = h.add_push("old", &gone.sub).await;
    let ok_id = h.add_push("new", &ok.sub).await;
    h.enable_all().await;
    let before = h.app_rows().await;
    h.tk.transport.reply(
        "updates.push.services.mozilla.com",
        sealpilot_kernel::testing::Reply {
            status: 410,
            body: String::new(),
            ..Default::default()
        },
    );
    let r = h.notify(TITLE, "x").await.unwrap();
    assert_eq!(r.delivered, vec![format!("notify.webpush:{ok_id}")]);
    assert_eq!(r.failed.len(), 1);
    // The next refresh drops the device; the app row is untouched (adopted tables are read-only).
    h.tk.emit(sealpilot_kernel::AdoptedChanged {
        table: "push_subscriptions".into(),
    })
    .await
    .unwrap();
    let want = vec![format!("notify.webpush:{ok_id}")];
    assert!(
        sealpilot_kernel::testing::eventually(std::time::Duration::from_secs(2), || h.services()
            == want)
        .await,
        "{:?}",
        h.services()
    );
    assert_eq!(h.app_rows().await, before);
    let (_, ch) = h
        .rpc("GET", "/api/p/notify.webpush/rpc/channels", None)
        .await;
    let row = ch
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == gone_id)
        .unwrap()
        .clone();
    assert_eq!(row["live"], json!(false));
}

#[tokio::test]
async fn rpc_test_with_an_unsaved_config_and_the_telegram_lookup() {
    let h = start().await;
    h.enable_all().await;
    let c = json!({"kind": "telegram", "bot_token": TG_TOKEN, "chat_id": "42"});
    let (st, v) = h
        .rpc(
            "POST",
            "/api/p/notify.telegram/rpc/test",
            Some(json!({"config": c, "text": "SealPilot is connected: alerts will arrive here."})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let cfg: ChannelConfig = serde_json::from_value(c).unwrap();
    let want = http_request(
        &cfg,
        "SealPilot",
        "SealPilot is connected: alerts will arrive here.",
    )
    .unwrap();
    let got = h.tk.transport.sent_to("api.telegram.org").pop().unwrap();
    assert_eq!(got.url, want.url);
    assert_eq!(
        got.json(),
        serde_json::from_slice::<Value>(&want.body).unwrap()
    );
    // Nothing was stored.
    assert!(h.app_rows().await.is_empty());

    // Lookup: the bot's name and the chats, from getMe and getUpdates.
    h.tk.transport.clear();
    h.tk.transport.reply(
        "api.telegram.org",
        sealpilot_kernel::testing::Reply {
            body: json!({"ok": true, "result": {"username": "desk_bot"}, "result_list": []})
                .to_string(),
            ..Default::default()
        },
    );
    let (st, v) = h
        .rpc(
            "POST",
            "/api/p/notify.telegram/rpc/lookup",
            Some(json!({"bot_token": TG_TOKEN})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["bot"], "desk_bot");
    let sent = h.tk.transport.sent_to("api.telegram.org");
    assert_eq!(sent.len(), 2);
    assert_eq!(
        sent[0].url,
        format!("https://api.telegram.org/bot{TG_TOKEN}/getMe")
    );
    assert!(sent[1].url.starts_with(&format!(
        "https://api.telegram.org/bot{TG_TOKEN}/getUpdates?limit=100"
    )));
    let (st, _) = h
        .rpc(
            "POST",
            "/api/p/notify.telegram/rpc/lookup",
            Some(json!({"bot_token": "a/b"})),
        )
        .await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn config_changes_the_format_and_is_validated() {
    let h = start().await;
    h.add_channel("tg", &configs()[0]).await;
    h.enable_all().await;
    let (_, schema) = h
        .rpc("GET", "/api/p/notify.telegram/rpc/schema", None)
        .await;
    assert_eq!(schema["properties"]["silent"]["type"], "boolean");
    assert_eq!(schema["additionalProperties"], json!(false));
    h.tk.configure(
        "notify.telegram",
        json!({"silent": true, "include_title": false}),
    )
    .await
    .unwrap();
    h.notify(TITLE, "body").await.unwrap();
    let got =
        h.tk.transport
            .sent_to("api.telegram.org")
            .pop()
            .unwrap()
            .json();
    assert_eq!(got["text"], "body");
    assert_eq!(got["disable_notification"], json!(true));
    // A level below min_level is skipped.
    h.tk.configure("notify.telegram", json!({"min_level": "alert"}))
        .await
        .unwrap();
    h.tk.transport.clear();
    h.sender()
        .notify()
        .send(sealpilot_kernel::Notification {
            title: "t".into(),
            body: "info".into(),
            level: sealpilot_kernel::NotifyLevel::Info,
            url: None,
            plugin: String::new(),
        })
        .await
        .unwrap();
    assert!(h.tk.transport.sent().is_empty());
    assert!(h
        .tk
        .configure("notify.telegram", json!({"colour": "red"}))
        .await
        .is_err());
}
