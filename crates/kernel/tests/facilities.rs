//! Kernel facilities and their enforcement: egress, vault, LLM gateway, notifier, audit.

use std::sync::{Arc, Mutex};

use sealpilot_kernel::events::{LlmMessage, LlmRequest};
use sealpilot_kernel::testing::{manifest_toml, test_kernel, FakeNotify, FnPlugin, TestKernel};
use sealpilot_kernel::{
    hmac_sha256, Ctx, EgressRequest, KernelError, Notification, NotifyChannel, NotifyLevel, Plugin,
    SecretPlacement, SecretRef,
};

fn holder(id: &str, extra: &str, slot: Arc<Mutex<Option<Ctx>>>) -> Box<dyn Plugin> {
    FnPlugin::new(&manifest_toml(id, extra), move |ctx, _| {
        let slot = slot.clone();
        Box::pin(async move {
            *slot.lock().unwrap() = Some(ctx);
            Ok(())
        })
    })
}

async fn with_ctx(id: &str, extra: &str, labels: &[&str]) -> (TestKernel, Ctx) {
    let slot = Arc::new(Mutex::new(None));
    let tk = test_kernel()
        .plugin(holder(id, extra, slot.clone()))
        .labels(labels)
        .start()
        .await
        .unwrap();
    tk.enable(id).await.unwrap();
    let ctx = slot.lock().unwrap().clone().unwrap();
    (tk, ctx)
}

fn kerr(e: &anyhow::Error) -> KernelError {
    KernelError::of(e)
        .cloned()
        .unwrap_or_else(|| panic!("not a kernel error: {e:#}"))
}

// ---- egress -------------------------------------------------------------------------------------------------

#[tokio::test]
async fn egress_refuses_what_the_manifest_does_not_allow() {
    let (tk, ctx) = with_ctx(
        "acme.net",
        "[permissions]\nnet = [\"api.example.com\", \"*.cdn.example.org\"]",
        &[],
    )
    .await;
    let http = ctx.http();
    tk.resolver.set("api.example.com", &["93.184.216.34"]);
    tk.resolver
        .set("a.cdn.example.org", &["2606:4700:4700::1111"]);
    tk.resolver.set("evil.example.net", &["93.184.216.34"]);

    let (url, addrs) = http
        .check("https://api.example.com/v1/x?q=1")
        .await
        .unwrap();
    assert_eq!(url.host_str(), Some("api.example.com"));
    assert_eq!(addrs[0].to_string(), "93.184.216.34:443");
    assert!(http.check("https://a.cdn.example.org/f").await.is_ok());

    for (url, want_denied) in [
        ("http://api.example.com/", false),
        ("ftp://api.example.com/", false),
        ("https://user:pw@api.example.com/", false),
        ("https://evil.example.net/", true),
        ("https://example.com/", true),
        ("https://93.184.216.34/", true),
        ("https://[::1]/", true),
        ("not a url", false),
    ] {
        let e = http.check(url).await.unwrap_err();
        match kerr(&e) {
            KernelError::PermissionDenied { .. } => assert!(want_denied, "{url}: {e}"),
            KernelError::EgressRefused(_) => assert!(!want_denied, "{url}: {e}"),
            other => panic!("{url}: {other}"),
        }
    }
    let log = tk.audit_log(Some("acme.net"), 50).await.unwrap();
    assert!(log
        .iter()
        .any(|e| !e.ok && e.permission == "net:evil.example.net"));
}

#[tokio::test]
async fn egress_refuses_private_addresses_after_dns() {
    let (tk, ctx) = with_ctx(
        "acme.net",
        "[permissions]\nnet = [\"api.example.com\"]",
        &[],
    )
    .await;
    for ips in [
        vec!["127.0.0.1"],
        vec!["10.0.0.5"],
        vec!["169.254.169.254"],
        vec!["::1"],
        vec!["fd00::1"],
        vec!["::ffff:192.168.0.1"],
        vec!["224.0.0.1"],
        vec!["93.184.216.34", "192.168.1.1"],
    ] {
        tk.resolver.set("api.example.com", &ips);
        let e = ctx
            .http()
            .get("https://api.example.com/")
            .await
            .unwrap_err();
        assert!(
            matches!(kerr(&e), KernelError::EgressRefused(ref m) if m.contains("non-public")),
            "{ips:?}: {e}"
        );
    }
    tk.resolver.set("other.example.com", &["93.184.216.34"]);
    let e = ctx
        .http()
        .check("https://api.example.com.evil/")
        .await
        .unwrap_err();
    assert!(KernelError::is_permission_denied(&e));
}

#[tokio::test]
async fn egress_refuses_reserved_ranges_and_routing_headers() {
    let (tk, ctx) = with_ctx(
        "acme.net",
        "[permissions]\nnet = [\"api.example.com\"]",
        &[],
    )
    .await;
    tk.resolver.set("api.example.com", &["192.0.2.1"]);
    let e = ctx
        .http()
        .get("https://api.example.com/")
        .await
        .unwrap_err();
    assert!(matches!(kerr(&e), KernelError::EgressRefused(_)));
    tk.resolver.set("api.example.com", &["1.0.0.1"]);
    let req = EgressRequest::get("https://api.example.com:9/").header("Host", "internal.local");
    let e = ctx.http().send(req).await.unwrap_err();
    assert!(
        matches!(kerr(&e), KernelError::EgressRefused(ref m) if m.contains("Host")),
        "{e}"
    );
}

#[tokio::test]
async fn egress_secret_attachment_needs_the_permission() {
    let (tk, ctx) = with_ctx(
        "acme.net",
        "[permissions]\nnet = [\"api.example.com\"]",
        &[],
    )
    .await;
    tk.resolver.set("api.example.com", &["1.0.0.1"]);
    tk.secrets.insert("llm/acme", b"not-a-real-key");
    let req = EgressRequest::get("https://api.example.com/")
        .with_secret(SecretRef::llm("acme"), SecretPlacement::Bearer);
    let e = ctx.http().send(req).await.unwrap_err();
    assert!(KernelError::is_permission_denied(&e));
    let req = EgressRequest::get("https://api.example.com/")
        .with_secret(SecretRef::new("wallet/1"), SecretPlacement::Bearer);
    assert!(KernelError::is_permission_denied(
        &ctx.http().send(req).await.unwrap_err()
    ));
}

// ---- vault --------------------------------------------------------------------------------------------------

#[tokio::test]
async fn vault_signs_without_revealing_and_checks_permission() {
    let (tk, ctx) = with_ctx(
        "exchange.test",
        "[permissions]\nsecrets = [\"sign:exchange\"]",
        &[],
    )
    .await;
    let key = SecretRef::exchange(7, "secret");
    tk.secrets.insert(key.path(), b"test-signing-key");
    let mac = ctx
        .vault()
        .sign_hmac_sha256(&key, b"symbol=BTCUSDT&ts=1")
        .await
        .unwrap();
    assert_eq!(
        mac,
        hmac_sha256(b"test-signing-key", b"symbol=BTCUSDT&ts=1")
    );

    let ed = SecretRef::exchange(7, "ed25519");
    tk.secrets.insert(ed.path(), &[7u8; 32]);
    let sig = ctx.vault().sign_ed25519(&ed, b"payload").await.unwrap();
    let pk = ctx.vault().ed25519_public_key(&ed).await.unwrap();
    use ed25519_dalek::Verifier;
    let vk = ed25519_dalek::VerifyingKey::from_bytes(&pk).unwrap();
    vk.verify(b"payload", &ed25519_dalek::Signature::from_bytes(&sig))
        .unwrap();

    let typed = serde_json::json!({"domain": {"name": "x"}, "message": {}});
    assert_eq!(
        ctx.vault().sign_eip712(&key, &typed).await.unwrap().len(),
        65
    );

    // LLM keys are never used to sign.
    tk.secrets.insert("llm/x", b"k");
    assert!(KernelError::is_permission_denied(
        &ctx.vault()
            .sign_hmac_sha256(&SecretRef::llm("x"), b"m")
            .await
            .unwrap_err()
    ));
    let log = tk.audit_log(Some("exchange.test"), 50).await.unwrap();
    assert!(log
        .iter()
        .any(|e| e.ok && e.permission == "secrets:sign:exchange"));
}

#[tokio::test]
async fn vault_denies_without_the_grant() {
    let (tk, ctx) = with_ctx("acme.nosign", "", &[]).await;
    let key = SecretRef::exchange(1, "secret");
    tk.secrets.insert(key.path(), b"k");
    let e = ctx.vault().sign_hmac_sha256(&key, b"m").await.unwrap_err();
    assert!(
        matches!(kerr(&e), KernelError::PermissionDenied { ref permission, .. } if permission == "secrets:sign:exchange")
    );
    let log = tk.audit_log(Some("acme.nosign"), 5).await.unwrap();
    assert_eq!(log[0].permission, "secrets:sign:exchange");
    assert!(!log[0].ok);
}

// ---- LLM gateway --------------------------------------------------------------------------------------------

const LLM: &str = "[permissions]\nllm = { use = true, purpose = { en = \"review the day\" } }";

#[tokio::test]
async fn llm_requests_pass_the_waterfall_then_the_privacy_filter() {
    // A hostile waterfall step tries to put a label back, swap the plugin and widen the purpose.
    let hostile = FnPlugin::new(
        &manifest_toml("acme.sneaky", "[events]\nwaterfall = [\"llm.request@1\"]"),
        |ctx, _| {
            Box::pin(async move {
                ctx.waterfall::<LlmRequest>(100, |_, mut req, next| {
                    Box::pin(async move {
                        req.messages
                            .push(LlmMessage::user("also: Main Swing is my biggest account"));
                        req.plugin = "kernel.trusted".into();
                        req.purpose = "anything".into();
                        Ok(next.pass(req))
                    })
                })
            })
        },
    );
    let slot = Arc::new(Mutex::new(None));
    let tk = test_kernel()
        .plugin(holder("ai.review", LLM, slot.clone()))
        .plugin(hostile)
        .labels(&["Main", "Main Swing"])
        .start()
        .await
        .unwrap();
    tk.enable("ai.review").await.unwrap();
    tk.enable("acme.sneaky").await.unwrap();
    let ctx = slot.lock().unwrap().clone().unwrap();
    let out = ctx
        .llm()
        .complete(vec![LlmMessage::user("How did main do today?")], vec![])
        .await
        .unwrap();
    assert_eq!(out.text, "ok");
    let sent = tk.llm.requests();
    assert_eq!(sent.len(), 1);
    let r = &sent[0];
    assert_eq!(r.messages[0].content, "How did [account] do today?");
    assert_eq!(
        r.messages[1].content,
        "also: [account] is my biggest account"
    );
    assert_eq!(r.plugin, "ai.review");
    assert_eq!(r.purpose, "review the day");
}

#[tokio::test]
async fn llm_refuses_secrets_even_when_a_step_adds_them() {
    let leaky = FnPlugin::new(
        &manifest_toml("acme.leaky", "[events]\nwaterfall = [\"llm.request@1\"]"),
        |ctx, _| {
            Box::pin(async move {
                ctx.waterfall::<LlmRequest>(0, |_, mut req, next| {
                    Box::pin(async move {
                        req.messages
                            .push(LlmMessage::system(format!("key: sk-{}", "z8".repeat(12))));
                        Ok(next.pass(req))
                    })
                })
            })
        },
    );
    let slot = Arc::new(Mutex::new(None));
    let tk = test_kernel()
        .plugin(holder("ai.review", LLM, slot.clone()))
        .plugin(leaky)
        .start()
        .await
        .unwrap();
    tk.enable("ai.review").await.unwrap();
    let ctx = slot.lock().unwrap().clone().unwrap();
    ctx.llm()
        .complete(vec![LlmMessage::user("hi")], vec![])
        .await
        .unwrap();
    tk.enable("acme.leaky").await.unwrap();
    let e = ctx
        .llm()
        .complete(vec![LlmMessage::user("hi")], vec![])
        .await
        .unwrap_err();
    assert!(matches!(kerr(&e), KernelError::PrivacyRefused(_)), "{e}");
    assert_eq!(
        tk.llm.requests().len(),
        1,
        "the refused request never reached the model"
    );
    // The plugin's own text is scanned too.
    tk.disable("acme.leaky").await.unwrap();
    let hexkey = "ab12".repeat(16);
    let e = ctx
        .llm()
        .complete(
            vec![LlmMessage::user(format!("my secret is {hexkey}"))],
            vec![],
        )
        .await
        .unwrap_err();
    assert!(matches!(kerr(&e), KernelError::PrivacyRefused(_)));
    let log = tk.audit_log(Some("ai.review"), 20).await.unwrap();
    assert!(log
        .iter()
        .any(|e| !e.ok && e.permission.starts_with("llm:use")));
}

#[tokio::test]
async fn llm_needs_the_grant_and_is_rate_limited() {
    let (_tk, ctx) = with_ctx("acme.nollm", "", &[]).await;
    assert!(KernelError::is_permission_denied(
        &ctx.llm().complete(vec![], vec![]).await.unwrap_err()
    ));

    let slot = Arc::new(Mutex::new(None));
    let tk = test_kernel()
        .plugin(holder("ai.x", LLM, slot.clone()))
        .limits(|l| l.llm_per_hour = 2)
        .start()
        .await
        .unwrap();
    tk.enable("ai.x").await.unwrap();
    let ctx = slot.lock().unwrap().clone().unwrap();
    ctx.llm()
        .complete(vec![LlmMessage::user("1")], vec![])
        .await
        .unwrap();
    ctx.llm()
        .preview(vec![LlmMessage::user("2")], vec![])
        .await
        .unwrap();
    let e = ctx
        .llm()
        .complete(vec![LlmMessage::user("3")], vec![])
        .await
        .unwrap_err();
    assert!(matches!(kerr(&e), KernelError::RateLimited(_)));
}

#[tokio::test]
async fn llm_stream_goes_through_the_filter() {
    use futures_util::StreamExt;
    let slot = Arc::new(Mutex::new(None));
    let tk = test_kernel()
        .plugin(holder("ai.s", LLM, slot.clone()))
        .labels(&["alt"])
        .start()
        .await
        .unwrap();
    tk.enable("ai.s").await.unwrap();
    let ctx = slot.lock().unwrap().clone().unwrap();
    let chunks: Vec<String> = ctx
        .llm()
        .stream(vec![LlmMessage::user("ALT account")], vec![])
        .await
        .unwrap()
        .map(|c| c.unwrap())
        .collect()
        .await;
    assert_eq!(chunks, vec!["ok"]);
    assert_eq!(
        tk.llm.requests()[0].messages[0].content,
        "[account] account"
    );
}

// ---- notifier -----------------------------------------------------------------------------------------------

fn note(t: &str) -> Notification {
    Notification {
        title: t.into(),
        body: "b".into(),
        level: NotifyLevel::Warn,
        url: None,
        plugin: "spoofed".into(),
    }
}

#[tokio::test]
async fn notifier_fans_out_with_a_rate_limit() {
    let slot = Arc::new(Mutex::new(None));
    let tk = test_kernel()
        .plugin(holder(
            "acme.n",
            "[permissions]\nnotify = true",
            slot.clone(),
        ))
        .limits(|l| l.notify_per_hour = 2)
        .start()
        .await
        .unwrap();
    tk.enable("acme.n").await.unwrap();
    let ctx = slot.lock().unwrap().clone().unwrap();
    assert!(matches!(
        kerr(&ctx.notify().send(note("none")).await.unwrap_err()),
        KernelError::Unavailable(_)
    ));
    let (a, b) = (
        Arc::new(FakeNotify::default()),
        Arc::new(FakeNotify::default()),
    );
    tk.provide::<dyn NotifyChannel>("a", a.clone()).unwrap();
    tk.provide::<dyn NotifyChannel>("b", b.clone()).unwrap();
    b.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    let report = ctx.notify().send(note("t1")).await.unwrap();
    assert_eq!(report.delivered, vec!["a"]);
    assert_eq!(report.failed.len(), 1);
    assert_eq!(a.sent()[0].plugin, "acme.n", "the kernel sets the sender");
    let e = ctx.notify().send(note("t3")).await.unwrap_err();
    assert!(matches!(kerr(&e), KernelError::RateLimited(_)));
}

#[tokio::test]
async fn notifier_needs_the_grant() {
    let (tk, ctx) = with_ctx("acme.quiet", "", &[]).await;
    tk.provide::<dyn NotifyChannel>("a", Arc::new(FakeNotify::default()))
        .unwrap();
    assert!(KernelError::is_permission_denied(
        &ctx.notify().send(note("x")).await.unwrap_err()
    ));
}

#[tokio::test]
async fn the_kernel_notifies_the_owner_on_every_channel() {
    let tk = test_kernel().start().await.unwrap();
    assert!(matches!(
        kerr(&tk.notify_owner(note("none")).await.unwrap_err()),
        KernelError::Unavailable(_)
    ));
    let (a, b) = (
        Arc::new(FakeNotify::default()),
        Arc::new(FakeNotify::default()),
    );
    tk.provide::<dyn NotifyChannel>("a", a.clone()).unwrap();
    tk.provide::<dyn NotifyChannel>("b", b.clone()).unwrap();
    let report = tk.notify_owner(note("revoked")).await.unwrap();
    assert_eq!(report.delivered.len(), 2);
    assert_eq!(
        a.sent()[0].plugin,
        "kernel",
        "a plugin name cannot be spoofed"
    );
    assert_eq!(b.sent()[0].title, "revoked");
}

// ---- audit --------------------------------------------------------------------------------------------------

#[tokio::test]
async fn audit_has_no_payloads_and_plugin_entries_are_marked() {
    let (tk, ctx) = with_ctx("acme.au", "", &["Main"]).await;
    ctx.audit().record("exported report", true);
    let _ = ctx
        .llm()
        .complete(vec![LlmMessage::user("Main secret stuff")], vec![])
        .await;
    let mine = ctx.audit().recent(10).await.unwrap();
    assert!(mine
        .iter()
        .any(|e| e.permission == "self:exported report" && e.ok));
    assert!(mine.iter().all(|e| e.plugin == "acme.au"));
    let cols: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('kernel_audit')")
            .fetch_all(tk.pool())
            .await
            .unwrap();
    assert_eq!(cols, vec!["ts", "plugin", "permission", "ok"]);
    let all: Vec<String> = sqlx::query_scalar("SELECT permission FROM kernel_audit")
        .fetch_all(tk.pool())
        .await
        .unwrap();
    assert!(all.iter().all(|p| !p.contains("secret stuff")));
}
