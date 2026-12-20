//! exchange.tastytrade through a test kernel: the kernel mints the OAuth access token from the stored refresh token
//! and client secret and attaches it, so the plugin never holds any of the three; the read-only check refuses a
//! grant that can trade or that cannot be confirmed; history and the day's result come from the replay. Responses
//! are the fixtures of `crates/exchange/fixtures/tastytrade`.

use std::sync::Arc;

use sealpilot_exchange::Exchange;
use sealpilot_kernel::exchange::{ExchangeAccount, ExchangeAdapter, HistoryCursor};
use sealpilot_kernel::testing::{manifest_toml, test_kernel, Reply, TestKernel};
use sealpilot_kernel::Manifest;

const PERMS: &str = "[permissions]\nnet = [\"api.tastyworks.com\", \"api.cert.tastyworks.com\"]\nsecrets = [\"sign:exchange\"]\n[provides]\nservices = [\"exchange:tastytrade\"]";
const HOST: &str = "api.tastyworks.com";
const SANDBOX: &str = "api.cert.tastyworks.com";
const REFRESH: &str = "rt-PERSONAL-GRANT-0123456789";
const CLIENT_SECRET: &str = "cs-OAUTH-CLIENT-9876543210";

macro_rules! fx {
    ($name:literal) => {
        include_str!(concat!(
            "../../../crates/exchange/fixtures/tastytrade/",
            $name,
            ".json"
        ))
    };
}

fn reply(body: &str) -> Reply {
    Reply {
        body: body.into(),
        ..Default::default()
    }
}

fn status(status: u16, body: &str) -> Reply {
    Reply {
        status,
        body: body.into(),
        ..Default::default()
    }
}

fn b64url(s: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s)
}

/// An access token: a JWT whose claims carry `scope`, unique per `n`.
fn token(scope: &str, n: u32) -> String {
    format!(
        "{}.{}.c2lnbmF0dXJl{n}",
        b64url(r#"{"alg":"ES256"}"#),
        b64url(&format!(r#"{{"sub":"U0000","scope":"{scope}","n":{n}}}"#))
    )
}

fn token_reply(scope: &str, n: u32) -> Reply {
    reply(&format!(
        r#"{{"access_token":"{}","token_type":"Bearer","expires_in":900}}"#,
        token(scope, n)
    ))
}

async fn kernel() -> TestKernel {
    let m = Manifest::parse(&manifest_toml("exchange.tastytrade", PERMS))
        .unwrap()
        .leak();
    let tk = test_kernel()
        .plugin(crate::plugin(m, Exchange::Tastytrade))
        .start()
        .await
        .unwrap();
    tk.enable("exchange.tastytrade").await.unwrap();
    tk.resolver.set(HOST, &["93.184.216.40"]);
    tk.resolver.set(SANDBOX, &["93.184.216.41"]);
    tk.secrets.insert("exchange/7/key", b"5WT00001");
    tk.secrets
        .insert("exchange/7/secret", CLIENT_SECRET.as_bytes());
    tk.secrets
        .insert("exchange/7/passphrase", REFRESH.as_bytes());
    tk
}

fn adapter(tk: &TestKernel) -> Arc<dyn ExchangeAdapter> {
    tk.services_of::<dyn ExchangeAdapter>()
        .into_iter()
        .find(|(n, _)| n == "tastytrade")
        .map(|(_, a)| a)
        .expect("adapter")
}

fn acct(kind: &str) -> ExchangeAccount {
    ExchangeAccount {
        id: 7,
        exchange: "tastytrade".into(),
        kind: kind.into(),
    }
}

/// The refresh token and the client secret go only into token requests' bodies; no API request, header or audit
/// line holds them.
async fn assert_grant_never_leaks(tk: &TestKernel) {
    tk.flush_audit().await;
    let log = format!("{:?}", tk.audit_log(None, 500).await.unwrap());
    for s in tk.transport.sent() {
        let is_token = s.url.ends_with("/oauth/token");
        let body = String::from_utf8_lossy(&s.body);
        let heads = format!("{:?} {}", s.headers, s.url);
        for n in [REFRESH, CLIENT_SECRET] {
            assert!(!heads.contains(n), "{} carries {n} outside its body", s.url);
            assert!(is_token || !body.contains(n), "{} carries {n}", s.url);
        }
    }
    for n in [REFRESH, CLIENT_SECRET, "c2lnbmF0dXJl"] {
        assert!(!log.contains(n), "the audit log holds {n}");
    }
}

#[tokio::test]
async fn a_read_only_grant_is_accepted_and_the_kernel_attaches_the_token() {
    let tk = kernel().await;
    tk.transport.queue(
        HOST,
        vec![
            // The grant's own scopes, then the probe for "trade" alone (refused: read-only), then the token for
            // the account list (asked for "read") and the list itself.
            token_reply("read", 1),
            status(
                400,
                r#"{"error":"invalid_scope","error_description":"scope exceeds the grant"}"#,
            ),
            token_reply("read", 2),
            reply(fx!("customer-accounts")),
        ],
    );
    let check = adapter(&tk).check_key(&acct("pending")).await.unwrap();
    assert!(check.read_only, "{check:?}");
    assert_eq!(check.account_kind, "tastytrade");
    let sent = tk.transport.sent_to(HOST);
    assert_eq!(sent.len(), 4);
    for (i, scope) in [(0, None), (1, Some("trade")), (2, Some("read"))] {
        assert_eq!(sent[i].method, "POST");
        assert_eq!(sent[i].url, "https://api.tastyworks.com/oauth/token");
        let b = sent[i].json();
        assert_eq!(b["grant_type"], "refresh_token");
        assert_eq!(b["refresh_token"], REFRESH);
        assert_eq!(b["client_secret"], CLIENT_SECRET);
        assert_eq!(b["scope"].as_str(), scope);
        assert!(sent[i]
            .header("user-agent")
            .is_some_and(|u| u.starts_with("sealpilot/")));
    }
    assert_eq!(
        sent[3].url,
        "https://api.tastyworks.com/customers/me/accounts"
    );
    assert_eq!(
        sent[3].header("authorization"),
        Some(format!("Bearer {}", token("read", 2)).as_str())
    );
    assert_grant_never_leaks(&tk).await;
}

#[tokio::test]
async fn a_grant_that_can_trade_or_cannot_be_confirmed_is_refused() {
    // The grant's token says "read trade".
    let tk = kernel().await;
    tk.transport.queue(
        HOST,
        vec![
            token_reply("read trade openid", 1),
            token_reply("trade", 2),
            token_reply("read", 3),
            reply(fx!("customer-accounts")),
        ],
    );
    let check = adapter(&tk).check_key(&acct("pending")).await.unwrap();
    assert!(!check.read_only);
    let codes: Vec<&str> = check.issues.iter().map(|i| i.code.as_str()).collect();
    assert_eq!(codes, ["can_trade"]);

    // Opaque tokens and a server error on the probe: nothing confirms read-only, so it is refused.
    let tk = kernel().await;
    tk.transport.queue(
        HOST,
        vec![
            reply(r#"{"access_token":"opaque-1","expires_in":900}"#),
            status(503, r#"{"error":"temporarily_unavailable"}"#),
            reply(r#"{"access_token":"opaque-2","expires_in":900}"#),
            reply(fx!("customer-accounts")),
        ],
    );
    let check = adapter(&tk).check_key(&acct("pending")).await.unwrap();
    assert!(!check.read_only);
    let codes: Vec<&str> = check.issues.iter().map(|i| i.code.as_str()).collect();
    assert_eq!(codes, ["scope_unverified"]);

    // An opaque token issued for "trade" alone: the grant can trade.
    let tk = kernel().await;
    tk.transport.queue(
        HOST,
        vec![
            reply(r#"{"access_token":"opaque-1","expires_in":900}"#),
            reply(r#"{"access_token":"opaque-2","expires_in":900}"#),
            reply(r#"{"access_token":"opaque-3","expires_in":900}"#),
            reply(fx!("customer-accounts")),
        ],
    );
    let check = adapter(&tk).check_key(&acct("pending")).await.unwrap();
    let codes: Vec<&str> = check.issues.iter().map(|i| i.code.as_str()).collect();
    assert_eq!(codes, ["can_trade"]);
    assert_grant_never_leaks(&tk).await;
}

#[tokio::test]
async fn a_sandbox_grant_is_found_on_the_sandbox() {
    let tk = kernel().await;
    tk.transport.reply(
        HOST,
        status(
            401,
            r#"{"error":"invalid_grant","error_description":"Grant not found"}"#,
        ),
    );
    tk.transport.queue(
        SANDBOX,
        vec![
            token_reply("read", 1),
            status(400, r#"{"error":"invalid_scope"}"#),
            token_reply("read", 2),
            reply(fx!("customer-accounts")),
        ],
    );
    let check = adapter(&tk).check_key(&acct("pending")).await.unwrap();
    assert!(check.read_only, "{check:?}");
    assert_eq!(check.account_kind, "tastytrade_sandbox");
    assert_eq!(
        tk.transport.sent_to(HOST).len(),
        1,
        "one refused token request"
    );
}

#[tokio::test]
async fn answers_that_echo_a_secret_reach_the_plugin_scrubbed() {
    let tk = kernel().await;
    let echo = format!(
        r#"{{"error":{{"code":"unauthorized","message":"bad {} {} {}"}}}}"#,
        token("read", 1),
        REFRESH,
        CLIENT_SECRET
    );
    // A 403 (not retried): the token, the refresh token and the client secret are scrubbed before the plugin
    // reads the answer, so they cannot be in its error.
    tk.transport
        .queue(HOST, vec![token_reply("read", 1), status(403, &echo)]);
    let e = adapter(&tk).equity(&acct("tastytrade")).await.unwrap_err();
    let msg = format!("{e:#}");
    assert!(msg.contains("tastytrade HTTP 403 unauthorized"), "{msg}");
    for n in [token("read", 1).as_str(), REFRESH, CLIENT_SECRET] {
        assert!(!msg.contains(n), "the plugin saw {n}: {msg}");
    }
    assert_grant_never_leaks(&tk).await;
}

#[tokio::test]
async fn view_equity_and_history_reuse_one_token() {
    let tk = kernel().await;
    tk.transport.queue(
        HOST,
        vec![
            token_reply("read", 1),
            reply(fx!("positions")),
            reply(fx!("orders-live")),
            reply(fx!("balances")),
            reply(fx!("transactions-p0")),
            reply(fx!("transactions-p1")),
        ],
    );
    let ad = adapter(&tk);
    let a = acct("tastytrade");
    let v = ad.view(&a).await.unwrap();
    assert_eq!(v.positions.len(), 2);
    assert!(v
        .positions
        .iter()
        .all(|p| p.liq_px.is_none() && p.leverage.is_none()));
    assert_eq!(v.stops.len(), 2);
    assert_eq!(ad.equity(&a).await.unwrap(), Some(32_550.5));
    let cur = HistoryCursor {
        now_ms: 1_797_552_000_000,
        ..Default::default()
    };
    let b = ad.history(&a, &cur).await.unwrap();
    assert_eq!(b.source, "fills");
    assert_eq!(b.fills.len(), 4);
    assert!(b.income.is_empty(), "stocks pay no funding");
    let realized: f64 = b.fills.iter().map(|f| f.realized).sum();
    assert!((realized - 125.0).abs() < 1e-9, "{realized}");
    let sent = tk.transport.sent_to(HOST);
    assert_eq!(
        sent.iter()
            .filter(|s| s.url.ends_with("/oauth/token"))
            .count(),
        1,
        "the token is cached for its 15 minutes"
    );
    assert!(sent[1..]
        .iter()
        .all(|s| s.method == "GET" && s.header("authorization").is_some()));
    // The book is kept: the day's result needs no full re-read (one page, nothing new).
    tk.transport.reply(HOST, reply(fx!("transactions-p1")));
    let day = ad
        .realized_since(&a, 1_797_465_600_000, 1_797_552_000_000)
        .await
        .unwrap();
    assert!((day - (125.0 - 0.19)).abs() < 1e-9, "{day}");
    assert_grant_never_leaks(&tk).await;
}

#[tokio::test]
async fn hosts_outside_the_manifest_and_a_missing_grant_are_refused() {
    let m = Manifest::parse(&manifest_toml(
        "exchange.tastytrade",
        "[permissions]\nnet = [\"api.tastyworks.com\", \"api.cert.tastyworks.com\"]\n[provides]\nservices = [\"exchange:tastytrade\"]",
    ))
    .unwrap()
    .leak();
    let tk = test_kernel()
        .plugin(crate::plugin(m, Exchange::Tastytrade))
        .start()
        .await
        .unwrap();
    tk.enable("exchange.tastytrade").await.unwrap();
    tk.resolver.set(HOST, &["93.184.216.40"]);
    tk.resolver.set(SANDBOX, &["93.184.216.41"]);
    tk.secrets.insert("exchange/7/key", b"5WT00001");
    tk.secrets
        .insert("exchange/7/passphrase", REFRESH.as_bytes());
    // Without `sign:exchange` the kernel does not load the grant: nothing is sent.
    let e = adapter(&tk).check_key(&acct("pending")).await.unwrap_err();
    assert!(
        format!("{e:#}").to_lowercase().contains("permission"),
        "{e:#}"
    );
    assert!(tk.transport.sent().is_empty());
}
