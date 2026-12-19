//! Secret placements, held secrets, adopted rows and kernel SMTP: the policy checks run before the transport.

use std::sync::{Arc, Mutex};

use sealpilot_kernel::adopt::{adopted_ref, SealOps};
use sealpilot_kernel::testing::{
    manifest_toml, test_kernel, FakeSealer, FnPlugin, Reply, TestKernel,
};
use sealpilot_kernel::{
    Ctx, EgressRequest, KernelError, Plugin, SecretPlacement, SmtpRequest, Sourced,
};
use serde_json::json;

fn holder(id: &str, extra: &str, slot: Arc<Mutex<Option<Ctx>>>) -> Box<dyn Plugin> {
    FnPlugin::new(&manifest_toml(id, extra), move |ctx, _| {
        let slot = slot.clone();
        Box::pin(async move {
            *slot.lock().unwrap() = Some(ctx);
            Ok(())
        })
    })
}

const NET: &str = "[permissions]\nnet = [\"api.example.com\", \"smtp.example.com\"]\n[storage]\nadopt = [\"channels\"]\n[secrets]\nfields = [\"password\"]\npublic = [\"smtp_host\", \"smtp_port\", \"username\", \"from\", \"to\"]";

async fn kernel() -> (TestKernel, Ctx) {
    let slot = Arc::new(Mutex::new(None));
    let tk = test_kernel()
        .autostart(false)
        .sealed_rows(Arc::new(FakeSealer))
        .plugin(holder("notify.email", NET, slot.clone()))
        .start()
        .await
        .unwrap();
    sqlx::query("CREATE TABLE channels (id INTEGER PRIMARY KEY, kind TEXT NOT NULL, label TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1, secret TEXT NOT NULL, created_at INTEGER NOT NULL)")
        .execute(tk.pool())
        .await
        .unwrap();
    let cfg = json!({"kind": "email", "smtp_host": "smtp.example.com", "smtp_port": "465", "username": "u@example.com", "password": "pw-secret-1", "from": "a@example.com", "to": "b@example.com"});
    let sealed = FakeSealer
        .seal("channel:1", cfg.to_string().as_bytes())
        .unwrap();
    sqlx::query(
        "INSERT INTO channels (id, kind, label, secret, created_at) VALUES (1, 'email', 'm', ?, 0)",
    )
    .bind(sealed)
    .execute(tk.pool())
    .await
    .unwrap();
    tk.resolver.set("api.example.com", &["93.184.216.34"]);
    tk.resolver.set("smtp.example.com", &["93.184.216.34"]);
    tk.enable("notify.email").await.unwrap();
    let ctx = slot.lock().unwrap().clone().unwrap();
    (tk, ctx)
}

fn kerr(e: &anyhow::Error) -> Option<&KernelError> {
    e.downcast_ref::<KernelError>()
}

#[tokio::test]
async fn placements_put_the_secret_where_asked_and_nowhere_else() {
    let (tk, ctx) = kernel().await;
    let held = ctx.vault().hold(b"ab:c/d e".to_vec());
    let r = held.secret_ref();
    let http = ctx.http();
    http.send(
        EgressRequest::get("https://api.example.com/bot{secret}/x?q=1")
            .with_secret(r.clone(), SecretPlacement::PathSegment),
    )
    .await
    .unwrap();
    http.send(
        EgressRequest::post("https://api.example.com/j")
            .json(&json!({"a": 1}))
            .unwrap()
            .with_secret(r.clone(), SecretPlacement::JsonField("tok".into())),
    )
    .await
    .unwrap();
    http.send(
        EgressRequest::get("https://api.example.com/h")
            .with_secret(r.clone(), SecretPlacement::Header("x-key".into())),
    )
    .await
    .unwrap();
    let sent = tk.transport.sent();
    assert_eq!(
        sent[0].url, "https://api.example.com/botab:c%2Fd%20e/x?q=1",
        "escaped: cannot leave the segment"
    );
    assert_eq!(sent[1].json(), json!({"a": 1, "tok": "ab:c/d e"}));
    assert_eq!(sent[2].header("x-key"), Some("ab:c/d e"));

    for (url, at) in [
        (
            "https://api.example.com/{secret}/{secret}",
            SecretPlacement::PathSegment,
        ),
        (
            "https://api.example.com/x?k={secret}",
            SecretPlacement::PathSegment,
        ),
        ("https://api.example.com/x", SecretPlacement::PathSegment),
        ("https://api.example.com/x", SecretPlacement::Url),
    ] {
        let e = http
            .send(EgressRequest::get(url).with_secret(r.clone(), at))
            .await
            .unwrap_err();
        assert!(
            matches!(kerr(&e), Some(KernelError::EgressRefused(_))),
            "{url}: {e}"
        );
    }
    let e = http
        .send(
            EgressRequest::post("https://api.example.com/j")
                .body("not json")
                .with_secret(r.clone(), SecretPlacement::JsonField("t".into())),
        )
        .await
        .unwrap_err();
    assert!(matches!(kerr(&e), Some(KernelError::EgressRefused(_))));
    assert_eq!(tk.transport.sent().len(), 3);

    // Released with its guard.
    drop(held);
    let e = http
        .send(
            EgressRequest::get("https://api.example.com/h").with_secret(r, SecretPlacement::Bearer),
        )
        .await
        .unwrap_err();
    assert!(matches!(kerr(&e), Some(KernelError::Unavailable(_))), "{e}");
}

#[tokio::test]
async fn a_secret_url_is_checked_like_any_url_and_never_quoted() {
    let (tk, ctx) = kernel().await;
    tk.resolver.set("evil.example.net", &["93.184.216.34"]);
    tk.resolver.set("inner.example.com", &["10.0.0.5"]);
    for (url, perm) in [
        ("https://evil.example.net/hook/sekrit-123", true),
        ("http://api.example.com/hook/sekrit-123", false),
        ("https://user:sekrit-123@api.example.com/", false),
    ] {
        let held = ctx.vault().hold(url.as_bytes().to_vec());
        let e = ctx
            .http()
            .send(EgressRequest::post("").with_secret(held.secret_ref(), SecretPlacement::Url))
            .await
            .unwrap_err();
        assert!(!format!("{e:#}").contains("sekrit-123"), "{e:#}");
        assert_eq!(
            matches!(kerr(&e), Some(KernelError::PermissionDenied { .. })),
            perm,
            "{url}: {e}"
        );
    }
    assert!(tk.transport.sent().is_empty());
    // Echoes of the secret in an answer are scrubbed.
    let held = ctx
        .vault()
        .hold(b"https://api.example.com/hook/sekrit-123".to_vec());
    tk.transport.reply(
        "api.example.com",
        Reply {
            body: "you sent https://api.example.com/hook/sekrit-123".into(),
            ..Default::default()
        },
    );
    let r = ctx
        .http()
        .send(EgressRequest::post("").with_secret(held.secret_ref(), SecretPlacement::Url))
        .await
        .unwrap();
    assert_eq!(r.text(), "you sent [redacted]");
}

#[tokio::test]
async fn smtp_uses_the_row_server_with_tls_and_refuses_private_addresses() {
    let (tk, ctx) = kernel().await;
    let r = |f: &str| adopted_ref("channels", "1", Some(f));
    let req = |host: Sourced| SmtpRequest {
        host,
        port: Sourced::Ref(r("smtp_port")),
        username: Sourced::Ref(r("username")),
        password: r("password"),
        from: "a@example.com".into(),
        to: "b@example.com".into(),
        subject: "s".into(),
        text: "t".into(),
    };
    ctx.smtp()
        .send(req(Sourced::Ref(r("smtp_host"))))
        .await
        .unwrap();
    let s = tk.smtp.sent().pop().unwrap();
    assert_eq!(
        (s.host.as_str(), s.port, s.implicit_tls, s.password.as_str()),
        ("smtp.example.com", 465, true, "pw-secret-1")
    );
    // A plain host must be a manifest host; one not listed is refused even if public.
    tk.resolver.set("mail.other.org", &["93.184.216.34"]);
    let e = ctx
        .smtp()
        .send(req(Sourced::Plain("mail.other.org".into())))
        .await
        .unwrap_err();
    assert!(
        matches!(kerr(&e), Some(KernelError::PermissionDenied { .. })),
        "{e}"
    );
    ctx.smtp()
        .send(req(Sourced::Plain("smtp.example.com".into())))
        .await
        .unwrap();
    // Private addresses after DNS, and IP literals, are refused.
    tk.resolver.set("smtp.example.com", &["192.168.1.10"]);
    let e = ctx
        .smtp()
        .send(req(Sourced::Ref(r("smtp_host"))))
        .await
        .unwrap_err();
    assert!(
        matches!(kerr(&e), Some(KernelError::EgressRefused(_))),
        "{e}"
    );
    let e = ctx
        .smtp()
        .send(req(Sourced::Plain("10.0.0.1".into())))
        .await
        .unwrap_err();
    assert!(
        matches!(kerr(&e), Some(KernelError::EgressRefused(_))),
        "{e}"
    );
    // The password field cannot be used as an address.
    let e = ctx
        .smtp()
        .send(req(Sourced::Ref(r("password"))))
        .await
        .unwrap_err();
    assert!(
        matches!(kerr(&e), Some(KernelError::PermissionDenied { .. })),
        "{e}"
    );
    assert_eq!(tk.smtp.sent().len(), 2);
    let audit = tk.audit_log(Some("notify.email"), 50).await.unwrap();
    assert!(audit
        .iter()
        .any(|a| a.ok && a.permission == "smtp:smtp.example.com"));
    assert!(audit.iter().all(|a| !a.permission.contains("pw-secret")));
}

#[tokio::test]
async fn adopted_rows_need_the_sealed_rows_backend_and_report_missing_rows() {
    let (_tk, ctx) = kernel().await;
    let a = ctx.adopted("channels").unwrap();
    assert_eq!(
        a.public_field("1", "smtp_host").await.unwrap(),
        "smtp.example.com"
    );
    let e = a.public_field("2", "smtp_host").await.unwrap_err();
    assert!(matches!(kerr(&e), Some(KernelError::Unavailable(_))), "{e}");
    let (public, secret) = a.fields();
    assert!(public.contains(&"smtp_host") && secret == vec!["password"]);
}
