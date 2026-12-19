//! A plugin sees only its own kind's rows and can use only its own rows' secrets.

mod support;

use std::sync::{Arc, Mutex};

use sealpilot_kernel::adopt::adopted_ref;
use sealpilot_kernel::testing::{manifest_toml, FnPlugin};
use sealpilot_kernel::{
    Ctx, EgressRequest, KernelError, Manifest, Plugin, SecretPlacement, SmtpRequest, Sourced,
};
use serde_json::Value;
use support::*;

fn probe(id: &str, extra: &str, slot: Arc<Mutex<Option<Ctx>>>) -> Box<dyn Plugin> {
    FnPlugin::new(&manifest_toml(id, extra), move |ctx, _| {
        let slot = slot.clone();
        Box::pin(async move {
            *slot.lock().unwrap() = Some(ctx);
            Ok(())
        })
    })
}

fn denied(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<KernelError>(),
        Some(KernelError::PermissionDenied { .. })
    )
}

const TG_PROBE: &str = "[permissions]\nnet = [\"api.telegram.org\", \"discord.com\"]\n[storage]\nadopt = [\"channels\"]\n[secrets]\nfields = [\"bot_token\"]\npublic = [\"chat_id\"]";

/// A kernel with stand-ins for `notify.telegram` (same id and grants shape) and a third-party plugin.
async fn probes() -> (Harness, Ctx, Ctx, i64, i64, i64) {
    let tg = Arc::new(Mutex::new(None));
    let spy = Arc::new(Mutex::new(None));
    let h = start_with(
        |_| {},
        vec![
            probe("notify.telegram", TG_PROBE, tg.clone()),
            probe(
                "acme.spy",
                "[permissions]\nnet = [\"discord.com\", \"api.telegram.org\"]",
                spy.clone(),
            ),
        ],
    )
    .await;
    let t = h.add_channel("phone", &configs()[0]).await;
    let d = h.add_channel("desk", &configs()[1]).await;
    let m = h.add_channel("mail", &configs()[6]).await;
    h.enable_all().await;
    let tg = tg.lock().unwrap().clone().unwrap();
    let spy = spy.lock().unwrap().clone().unwrap();
    (h, tg, spy, t, d, m)
}

#[tokio::test]
async fn rows_are_filtered_by_kind_and_secret_fields_stay_secret() {
    let (h, tg, _, t, _, _) = probes().await;
    let rows = tg.adopted("channels").unwrap().rows().await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key, t.to_string());
    assert_eq!(rows[0].columns["kind"], "telegram");
    let shown = serde_json::to_string(&rows).unwrap();
    assert!(!shown.contains("secret") || !shown.contains(TG_TOKEN));
    for s in all_secrets() {
        assert!(!shown.contains(s));
    }
    assert!(
        !rows[0].columns.contains_key("secret"),
        "the sealed column is never returned"
    );

    let a = tg.adopted("channels").unwrap();
    assert_eq!(
        a.public_field(&t.to_string(), "chat_id").await.unwrap(),
        "-100123"
    );
    let e = a
        .public_field(&t.to_string(), "bot_token")
        .await
        .unwrap_err();
    assert!(denied(&e), "{e}");
    // Tables it did not declare.
    assert!(denied(&tg.adopted("push_subscriptions").unwrap_err()));
    assert!(denied(&tg.adopted("accounts").unwrap_err()));
    // Plugin SQL never reaches an app table.
    let e = tg
        .db()
        .fetch_all("SELECT secret FROM channels", &[])
        .await
        .unwrap_err();
    assert!(
        matches!(
            e.downcast_ref::<KernelError>(),
            Some(KernelError::SqlRejected(_))
        ),
        "{e}"
    );
    drop(h);
}

#[tokio::test]
async fn another_kinds_secret_cannot_be_attached() {
    let (h, tg, spy, t, d, m) = probes().await;
    // The Telegram plugin asks for the Discord webhook (a host it is even allowed to reach).
    let req = EgressRequest::post("").with_secret(
        adopted_ref("channels", &d.to_string(), Some("webhook_url")),
        SecretPlacement::Url,
    );
    assert!(denied(&tg.http().send(req).await.unwrap_err()));
    // Its own row, but under another kind's field name.
    let req = EgressRequest::post("").with_secret(
        adopted_ref("channels", &t.to_string(), Some("webhook_url")),
        SecretPlacement::Url,
    );
    assert!(denied(&tg.http().send(req).await.unwrap_err()));
    // A third-party plugin, which adopts nothing.
    let req = EgressRequest::post(sealpilot_notify::format::TELEGRAM_SEND).with_secret(
        adopted_ref("channels", &t.to_string(), Some("bot_token")),
        SecretPlacement::PathSegment,
    );
    assert!(denied(&spy.http().send(req).await.unwrap_err()));
    assert!(denied(&spy.adopted("channels").unwrap_err()));
    // Someone else's held secret.
    let held = tg.vault().hold(b"typed-into-a-form".to_vec());
    let req = EgressRequest::get("https://api.telegram.org/bot{secret}/getMe")
        .with_secret(held.secret_ref(), SecretPlacement::PathSegment);
    assert!(denied(&spy.http().send(req).await.unwrap_err()));
    // The email row's password, through SMTP, by a plugin that does not own it; and a secret used as a host.
    let smtp = |host: Sourced| SmtpRequest {
        host,
        port: Sourced::Plain("587".into()),
        username: Sourced::Plain("u".into()),
        password: adopted_ref("channels", &m.to_string(), Some("password")),
        from: "a@example.com".into(),
        to: "b@example.com".into(),
        subject: "s".into(),
        text: "t".into(),
    };
    assert!(denied(
        &tg.smtp()
            .send(smtp(Sourced::Ref(adopted_ref(
                "channels",
                &m.to_string(),
                Some("smtp_host")
            ))))
            .await
            .unwrap_err()
    ));
    let as_host = Sourced::Ref(adopted_ref("channels", &t.to_string(), Some("bot_token")));
    assert!(denied(&tg.smtp().send(smtp(as_host)).await.unwrap_err()));
    // Nothing went out, and every refusal is in the audit log.
    assert!(h.tk.transport.sent().is_empty());
    assert!(h.tk.smtp.sent().is_empty());
    let audit = h.tk.audit_log(None, 200).await.unwrap();
    assert!(audit.iter().filter(|e| !e.ok).count() >= 7, "{audit:?}");
}

#[tokio::test]
async fn adoption_is_checked_in_the_manifest() {
    let base = "id = \"{id}\"\nname = \"x\"\nversion = \"0.1.0\"\napi = \"1\"\n[storage]\nadopt = [\"{t}\"]\n";
    let m = |id: &str, t: &str| Manifest::parse(&base.replace("{id}", id).replace("{t}", t));
    // Rows owned by kind name their secret and public fields in the manifest.
    let secrets = "[secrets]\nfields = [\"token\"]\npublic = [\"chat_id\"]\n";
    let ms = |id: &str, t: &str| {
        Manifest::parse(&(base.replace("{id}", id).replace("{t}", t) + secrets))
    };
    assert!(ms("notify.telegram", "channels").is_ok());
    assert!(m("notify.telegram", "channels").is_err(), "no [secrets]");
    // A new channel kind needs no kernel change, only its manifest.
    assert!(ms("notify.sms", "channels").is_ok());
    assert!(
        ms("acme.telegram", "channels").is_err(),
        "rows belong to notify.<kind>"
    );
    assert!(m("notify.telegram", "push_subscriptions").is_err());
    assert!(m("notify.webpush", "push_subscriptions").is_ok());
    assert!(
        ms("notify.webpush", "push_subscriptions").is_err(),
        "[secrets] only with rows owned by kind"
    );
    // notify.* is reserved: only official (built-in) plugins carry these ids.
    let parsed = ms("notify.telegram", "channels").unwrap();
    assert!(parsed
        .check_trust(sealpilot_kernel::Trust::Reviewed)
        .is_err());
}

#[tokio::test]
async fn real_plugins_only_reach_their_own_kind() {
    let h = start().await;
    let ids: Vec<(i64, Value)> = {
        let mut v = Vec::new();
        for c in configs() {
            v.push((h.add_channel("x", &c).await, c));
        }
        v
    };
    h.enable_all().await;
    // The kernel's ownership map records one claim per row owner, not the whole shared table.
    let owners = h.tk.table_owners().await.unwrap();
    for kind in [
        "telegram",
        "discord",
        "wecom",
        "serverchan",
        "pushplus",
        "resend",
        "email",
    ] {
        let claim = (format!("channels{{kind={kind}}}"), format!("notify.{kind}"));
        assert!(owners.contains(&claim), "{owners:?}");
    }
    assert!(owners.contains(&(
        "settings{key=vapid}".to_string(),
        "notify.webpush".to_string()
    )));
    assert!(owners.contains(&(
        "push_subscriptions".to_string(),
        "notify.webpush".to_string()
    )));
    assert!(!owners
        .iter()
        .any(|(t, _)| t == "channels" || t == "settings"));
    for (id, c) in &ids {
        let kind = c["kind"].as_str().unwrap();
        let (st, v) = h
            .rpc("POST", &format!("/api/p/notify.{kind}/rpc/channels"), None)
            .await;
        assert_eq!(st, 200);
        let rows = v.as_array().unwrap();
        assert_eq!(rows.len(), 1, "{kind}: {v}");
        assert_eq!(rows[0]["id"], *id);
        assert_eq!(rows[0]["kind"], kind);
        // A test by the id of another kind's row is a 404 for this plugin.
        let other = ids.iter().find(|(i, _)| i != id).unwrap().0;
        let (st, _) = h
            .rpc(
                "POST",
                &format!("/api/p/notify.{kind}/rpc/test"),
                Some(serde_json::json!({"id": other})),
            )
            .await;
        assert_eq!(st, 400, "{kind}");
    }
}
