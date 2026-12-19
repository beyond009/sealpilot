use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use sealpilot_exchange::Exchange;
use sealpilot_kernel::exchange::{ExchangeAccount, ExchangeAdapter, StreamEvent};
use sealpilot_kernel::testing::{manifest_toml, test_kernel, Reply, TestKernel};
use sealpilot_kernel::{hmac_sha256, KernelError, Manifest};
use tokio::sync::mpsc;

const OKX_PERMS: &str = "[permissions]\nnet = [\"www.okx.com\", \"ws.okx.com\"]\nsecrets = [\"sign:exchange\"]\n[provides]\nservices = [\"exchange:okx\"]";

async fn kernel(perms: &str) -> TestKernel {
    let m = Manifest::parse(&manifest_toml("exchange.okx", perms))
        .unwrap()
        .leak();
    let tk = test_kernel()
        .plugin(crate::plugin(m, Exchange::Okx))
        .start()
        .await
        .unwrap();
    tk.enable("exchange.okx").await.unwrap();
    tk.resolver.set("www.okx.com", &["93.184.216.34"]);
    tk.resolver.set("ws.okx.com", &["93.184.216.35"]);
    tk.secrets.insert("exchange/7/key", b"PUBKEY");
    tk.secrets.insert("exchange/7/secret", b"TOPSECRET-123");
    tk.secrets.insert("exchange/7/passphrase", b"PASS-PHRASE-9");
    tk
}

fn adapter(tk: &TestKernel) -> Arc<dyn ExchangeAdapter> {
    tk.services_of::<dyn ExchangeAdapter>()
        .into_iter()
        .find(|(n, _)| n == "okx")
        .map(|(_, a)| a)
        .expect("okx adapter")
}

fn acct() -> ExchangeAccount {
    ExchangeAccount {
        id: 7,
        exchange: "okx".into(),
        kind: "okx".into(),
    }
}

async fn assert_no_secret_in_audit(tk: &TestKernel) {
    tk.flush_audit().await;
    let log = format!("{:?}", tk.audit_log(None, 500).await.unwrap());
    assert!(!log.contains("TOPSECRET") && !log.contains("PASS-PHRASE"));
}

#[tokio::test]
async fn okx_requests_are_signed_by_the_vault_and_get_the_passphrase_from_the_kernel() {
    let tk = kernel(OKX_PERMS).await;
    tk.transport.reply(
        "www.okx.com",
        Reply {
            body: r#"{"code":"0","data":[{"perm":"read_only","ip":"1.2.3.4"}]}"#.into(),
            ..Default::default()
        },
    );
    let check = adapter(&tk).check_key(&acct()).await.unwrap();
    assert!(check.read_only, "{check:?}");
    let sent = tk.transport.sent_to("www.okx.com");
    assert_eq!(sent.len(), 1);
    let s = &sent[0];
    assert_eq!(s.header("OK-ACCESS-KEY"), Some("PUBKEY"));
    assert_eq!(s.header("OK-ACCESS-PASSPHRASE"), Some("PASS-PHRASE-9"));
    let ts = s.header("OK-ACCESS-TIMESTAMP").unwrap();
    let want = base64::engine::general_purpose::STANDARD.encode(hmac_sha256(
        b"TOPSECRET-123",
        format!("{ts}GET/api/v5/account/config").as_bytes(),
    ));
    assert_eq!(s.header("OK-ACCESS-SIGN"), Some(want.as_str()));
    assert!(!s.url.contains("TOPSECRET"));
    assert_no_secret_in_audit(&tk).await;
}

#[tokio::test]
async fn without_the_signing_grant_nothing_is_sent() {
    let tk = kernel(
        "[permissions]\nnet = [\"www.okx.com\", \"ws.okx.com\"]\n[provides]\nservices = [\"exchange:okx\"]",
    )
    .await;
    let e = adapter(&tk).view(&acct()).await.unwrap_err();
    assert!(matches!(
        KernelError::of(&e),
        Some(KernelError::PermissionDenied { .. })
    ));
    assert!(tk.transport.sent().is_empty());
    assert!(tk.ws.opened().is_empty());
}

#[tokio::test]
async fn hosts_outside_the_manifest_are_refused() {
    let tk = kernel(
        "[permissions]\nnet = [\"ws.okx.com\"]\nsecrets = [\"sign:exchange\"]\n[provides]\nservices = [\"exchange:okx\"]",
    )
    .await;
    let e = adapter(&tk).view(&acct()).await.unwrap_err();
    assert!(format!("{e:#}").contains("net:www.okx.com"), "{e:#}");
    assert!(tk.transport.sent().is_empty());
}

#[tokio::test]
async fn okx_stream_logs_in_through_the_kernel() {
    let tk = kernel(OKX_PERMS).await;
    tk.ws.script("ws.okx.com", |frame| {
        if frame.contains("\"login\"") {
            vec![r#"{"event":"login","code":"0"}"#.into()]
        } else if frame.contains("subscribe") {
            vec![
                r#"{"arg":{"channel":"orders"},"data":[{"instId":"BTC-USDT-SWAP","side":"buy","state":"live","ordType":"limit","px":"100","sz":"1","accFillSz":"0","avgPx":"","reduceOnly":"false","pnl":"0","ordId":"1","uTime":"1"}]}"#.into(),
            ]
        } else {
            vec![]
        }
    });
    let (tx, mut rx) = mpsc::channel(8);
    let ad = adapter(&tk);
    tokio::time::timeout(Duration::from_secs(5), ad.stream(&acct(), 0, tx))
        .await
        .expect("the fake ends the stream")
        .ok();
    let frames = tk.ws.frames();
    let login = &frames[0].1;
    assert!(
        login.contains("\"passphrase\":\"PASS-PHRASE-9\""),
        "{login}"
    );
    assert!(login.contains("\"apiKey\":\"PUBKEY\""));
    assert!(!login.contains("TOPSECRET"));
    let mut orders = 0;
    while let Ok(e) = rx.try_recv() {
        if matches!(e, StreamEvent::Order(_)) {
            orders += 1;
        }
    }
    assert_eq!(orders, 1);
    assert_no_secret_in_audit(&tk).await;
}
