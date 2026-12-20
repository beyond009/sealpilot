//! Channel secrets never show up in what a plugin can see, in logs, in audit entries, in errors or in status.

mod support;

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

use sealpilot_kernel::testing::Reply;
use serde_json::json;
use support::*;

#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);

impl Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Every log line of the process, at TRACE.
fn logs() -> &'static Buf {
    static LOGS: OnceLock<Buf> = OnceLock::new();
    LOGS.get_or_init(|| {
        let buf = Buf::default();
        let w = buf.clone();
        let sub = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(move || w.clone())
            .finish();
        tracing::subscriber::set_global_default(sub).unwrap();
        buf
    })
}

fn assert_clean(what: &str, text: &str) {
    for s in all_secrets() {
        assert!(!text.contains(s), "{what} contains a secret ({s}):\n{text}");
    }
}

#[tokio::test]
async fn secrets_stay_out_of_plugin_data_logs_audit_errors_and_status() {
    let logs = logs();
    let h = start().await;
    let mut ids = Vec::new();
    for c in configs() {
        ids.push(h.add_channel("x", &c).await);
    }
    h.enable_all().await;

    // Services echo the token back and fail; the network errors mention the full URL.
    h.tk.transport.reply(
        "api.telegram.org",
        Reply {
            status: 401,
            body: json!({"description": format!("bad token {TG_TOKEN}")}).to_string(),
            ..Default::default()
        },
    );
    h.tk.transport.reply(
        "discord.com",
        Reply {
            error: Some(format!("error sending request for url ({DISCORD_URL})")),
            ..Default::default()
        },
    );
    h.tk.transport.reply(
        "www.pushplus.plus",
        Reply {
            body: json!({"code": 900, "msg": format!("token {PP_TOKEN} invalid")}).to_string(),
            ..Default::default()
        },
    );
    h.tk.transport.reply(
        "sctapi.ftqq.com",
        Reply {
            status: 403,
            body: format!("key%20{}", "SCTtestsendkey77"),
            ..Default::default()
        },
    );
    *h.tk.smtp.fail.lock().unwrap() = Some(format!("535 auth failed for password {SMTP_PASS}"));

    let r = h.notify("SealPilot", "alert").await.unwrap();
    assert_eq!(r.failed.len(), 5, "{r:?}");
    assert_clean("notify report", &format!("{r:?}"));

    // A successful round too, then the rpc views and the status tables.
    for p in [
        "api.telegram.org",
        "discord.com",
        "www.pushplus.plus",
        "sctapi.ftqq.com",
    ] {
        h.tk.transport.reply(p, Reply::default());
    }
    *h.tk.smtp.fail.lock().unwrap() = None;
    let r = h.notify("SealPilot", "alert").await.unwrap();
    assert!(r.failed.is_empty(), "{r:?}");
    for kind in [
        "telegram",
        "discord",
        "wecom",
        "serverchan",
        "pushplus",
        "resend",
        "email",
    ] {
        let (_, v) = h
            .rpc("POST", &format!("/api/p/notify.{kind}/rpc/channels"), None)
            .await;
        assert_clean("rpc channels", &v.to_string());
        let (_, v) = h
            .rpc(
                "POST",
                &format!("/api/p/notify.{kind}/rpc/test"),
                Some(json!({"id": 99999})),
            )
            .await;
        assert_clean("rpc test", &v.to_string());
    }
    // Lookup with a token: errors and answers carry no token.
    h.tk.transport.reply(
        "api.telegram.org",
        Reply {
            status: 401,
            body: json!({"ok": false, "description": format!("Unauthorized {TG_TOKEN}")})
                .to_string(),
            ..Default::default()
        },
    );
    let (_, v) = h
        .rpc(
            "POST",
            "/api/p/notify.telegram/rpc/lookup",
            Some(json!({"bot_token": TG_TOKEN})),
        )
        .await;
    assert_clean("lookup", &v.to_string());

    // Everything a plugin can read from the kernel about its rows.
    let mut seen = String::new();
    for s in h.tk.services() {
        seen.push_str(&format!("{s:?}"));
    }
    for st in h.tk.status() {
        seen.push_str(&format!("{st:?}"));
        seen.push_str(&format!("{:?}", h.tk.effects(&st.id)));
    }
    assert_clean("services and status", &seen);
    let audit = h.tk.audit_log(None, 1000).await.unwrap();
    assert!(!audit.is_empty());
    assert_clean("audit", &format!("{audit:?}"));
    for kind in [
        "telegram",
        "discord",
        "wecom",
        "serverchan",
        "pushplus",
        "resend",
        "email",
    ] {
        let p = format!("p_notify_{kind}__status");
        let rows: Vec<(i64, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT channel_id, last_error FROM {p}"
        )))
        .fetch_all(h.tk.pool())
        .await
        .unwrap();
        assert_clean("status table", &format!("{rows:?}"));
    }
    let kv: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM kernel_kv")
        .fetch_all(h.tk.pool())
        .await
        .unwrap();
    assert_clean("kv", &format!("{kv:?}"));

    // The sealed column itself holds no plaintext.
    let sealed: Vec<String> = sqlx::query_scalar("SELECT secret FROM channels")
        .fetch_all(h.tk.pool())
        .await
        .unwrap();
    assert_clean("sealed rows", &sealed.join("\n"));

    let text = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(text.len() > 100, "logging was captured");
    assert_clean("logs", &text);

    // But the secrets did reach the wire, put there by the kernel.
    let sent = h.tk.transport.sent();
    assert!(sent.iter().any(|s| s.url.contains(TG_TOKEN)));
    assert!(sent.iter().any(|s| s.url == DISCORD_URL));
    assert!(sent.iter().any(|s| s.json()["token"] == PP_TOKEN));
    assert!(sent
        .iter()
        .any(|s| s.header("authorization") == Some(&format!("Bearer {RESEND_KEY}"))));
    assert!(h.tk.smtp.sent().iter().any(|s| s.password == SMTP_PASS));
}

#[tokio::test]
async fn debug_output_of_requests_hides_secrets() {
    let cfg: sealpilot_notify::ChannelConfig =
        serde_json::from_value(configs()[1].clone()).unwrap();
    let w = sealpilot_notify::http_request(&cfg, "t", "x").unwrap();
    assert_clean("notify WireRequest", &format!("{w:?}"));
    assert_clean("ChannelConfig", &format!("{cfg:?}"));
    let _ = writeln!(std::io::sink(), "{w:?}");
}
