//! exchange.coinbase and exchange.kraken through a test kernel: requests signed by the vault (the private key is
//! never handed to the plugin and never leaves the kernel), the permission refusal, history and streams through
//! `ctx.http` / `ctx.ws` fakes. Responses are the fixtures of `crates/exchange/fixtures`.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use p256::ecdsa::signature::Verifier;
use sealpilot_exchange::Exchange;
use sealpilot_kernel::exchange::{
    ExchangeAccount, ExchangeAdapter, HistoryCursor, IncomeKind, StreamEvent,
};
use sealpilot_kernel::testing::{manifest_toml, test_kernel, Reply, TestKernel};
use sealpilot_kernel::{hmac_sha512_b64key, Manifest};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

const CB_PERMS: &str = "[permissions]\nnet = [\"api.coinbase.com\", \"advanced-trade-ws-user.coinbase.com\"]\nsecrets = [\"sign:exchange\"]\n[provides]\nservices = [\"exchange:coinbase\"]";
const KR_PERMS: &str = "[permissions]\nnet = [\"futures.kraken.com\"]\nsecrets = [\"sign:exchange\"]\n[provides]\nservices = [\"exchange:kraken\"]";
const CB_KEY: &str = "organizations/org-1/apiKeys/key-1";
/// The secret of Kraken's documented WebSocket challenge example.
const KR_SECRET: &str =
    "7zxMEF5p/Z8l2p2U7Ghv6x14Af+Fx+92tPgUdVQ748FOIrEoT9bgT+bTRfXc5pz8na+hL/QdrCVG7bh9KpT0eMTm";

macro_rules! fx {
    ($ex:literal, $name:literal) => {
        include_str!(concat!(
            "../../../crates/exchange/fixtures/",
            $ex,
            "/",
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

/// The RFC 6979 A.2.5 P-256 key, as the SEC1 PEM block Coinbase hands out.
fn cb_signing_key() -> p256::ecdsa::SigningKey {
    let x =
        hex::decode("c9afa9d845ba75166b5c215767b1d6934e50c3db36e89b127b8a622b120f6721").unwrap();
    p256::ecdsa::SigningKey::from_slice(&x).unwrap()
}

fn cb_pem() -> String {
    let sk = p256::SecretKey::from_slice(&cb_signing_key().to_bytes()).unwrap();
    sk.to_sec1_pem(p256::pkcs8::LineEnding::LF)
        .unwrap()
        .to_string()
}

async fn kernel(id: &str, perms: &str, ex: Exchange) -> TestKernel {
    let m = Manifest::parse(&manifest_toml(id, perms)).unwrap().leak();
    let tk = test_kernel()
        .plugin(crate::plugin(m, ex))
        .start()
        .await
        .unwrap();
    tk.enable(id).await.unwrap();
    tk.resolver.set("api.coinbase.com", &["93.184.216.34"]);
    tk.resolver
        .set("advanced-trade-ws-user.coinbase.com", &["93.184.216.35"]);
    tk.resolver.set("futures.kraken.com", &["93.184.216.36"]);
    match ex {
        Exchange::Coinbase => {
            tk.secrets.insert("exchange/7/key", CB_KEY.as_bytes());
            tk.secrets.insert("exchange/7/secret", cb_pem().as_bytes());
        }
        _ => {
            tk.secrets.insert("exchange/7/key", b"KRAKEN-PUBLIC");
            tk.secrets.insert("exchange/7/secret", KR_SECRET.as_bytes());
        }
    }
    tk
}

fn adapter(tk: &TestKernel, name: &str) -> Arc<dyn ExchangeAdapter> {
    tk.services_of::<dyn ExchangeAdapter>()
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, a)| a)
        .expect("adapter")
}

fn acct(ex: &str) -> ExchangeAccount {
    ExchangeAccount {
        id: 7,
        exchange: ex.into(),
        kind: ex.into(),
    }
}

/// The private key's body (any line of the PEM block between its armour lines).
fn pem_lines() -> Vec<String> {
    cb_pem()
        .lines()
        .filter(|l| !l.starts_with("-----") && !l.is_empty())
        .map(str::to_string)
        .collect()
}

async fn assert_never_seen(tk: &TestKernel, needles: &[String]) {
    tk.flush_audit().await;
    let log = format!("{:?}", tk.audit_log(None, 500).await.unwrap());
    let sent = format!("{:?}", tk.transport.sent());
    let frames = format!("{:?}", tk.ws.frames());
    for n in needles {
        assert!(!log.contains(n.as_str()), "audit log holds {n}");
        assert!(!sent.contains(n.as_str()), "a request holds {n}");
        assert!(!frames.contains(n.as_str()), "a frame holds {n}");
    }
}

fn b64url(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .unwrap()
}

/// Checks a request's JWT against the key's public half; returns its claims.
fn verify_jwt(auth: &str) -> serde_json::Value {
    let jwt = auth.strip_prefix("Bearer ").expect("a bearer token");
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3);
    let sig = p256::ecdsa::Signature::from_slice(&b64url(parts[2])).unwrap();
    cb_signing_key()
        .verifying_key()
        .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig)
        .expect("signed with the stored key");
    let header: serde_json::Value = serde_json::from_slice(&b64url(parts[0])).unwrap();
    assert_eq!(header["alg"], "ES256");
    assert_eq!(header["kid"], CB_KEY);
    serde_json::from_slice(&b64url(parts[1])).unwrap()
}

#[tokio::test]
async fn coinbase_requests_carry_a_jwt_the_vault_signed() {
    let tk = kernel("exchange.coinbase", CB_PERMS, Exchange::Coinbase).await;
    tk.transport.reply(
        "api.coinbase.com",
        reply(fx!("coinbase", "key-permissions-view")),
    );
    let check = adapter(&tk, "coinbase")
        .check_key(&acct("coinbase"))
        .await
        .unwrap();
    assert!(check.read_only, "{check:?}");
    let sent = tk.transport.sent_to("api.coinbase.com");
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].url,
        "https://api.coinbase.com/api/v3/brokerage/key_permissions"
    );
    let claims = verify_jwt(sent[0].header("Authorization").unwrap());
    assert_eq!(
        claims["uri"],
        "GET api.coinbase.com/api/v3/brokerage/key_permissions"
    );
    assert_eq!(
        (claims["iss"].as_str(), claims["sub"].as_str()),
        (Some("cdp"), Some(CB_KEY))
    );
    // The kernel signs: the key's body is in no request, frame or audit line. (The plugin's vault handle has
    // no call that returns a stored secret: only the key name, signatures and public keys.)
    assert_never_seen(&tk, &pem_lines()).await;
}

#[tokio::test]
async fn coinbase_trading_key_is_refused() {
    let tk = kernel("exchange.coinbase", CB_PERMS, Exchange::Coinbase).await;
    tk.transport.reply(
        "api.coinbase.com",
        reply(fx!("coinbase", "key-permissions-trade")),
    );
    let check = adapter(&tk, "coinbase")
        .check_key(&acct("coinbase"))
        .await
        .unwrap();
    assert!(!check.read_only);
    assert!(
        check.problems.iter().any(|p| p.contains("trade")),
        "{check:?}"
    );
    assert!(
        check.problems.iter().any(|p| p.contains("transfer")),
        "{check:?}"
    );
    let codes: Vec<&str> = check.issues.iter().map(|i| i.code.as_str()).collect();
    assert_eq!(codes, ["can_trade", "can_transfer"]);
}

#[tokio::test]
async fn coinbase_history_replays_fills_once_and_keeps_the_book() {
    let tk = kernel("exchange.coinbase", CB_PERMS, Exchange::Coinbase).await;
    let eth_btc = r#"{"product_id":"ETH-BTC","product_type":"SPOT","quote_currency_id":"BTC"}"#;
    tk.transport.queue(
        "api.coinbase.com",
        vec![
            reply(fx!("coinbase", "fills")),
            reply(fx!("coinbase", "product-bit")),
            reply(fx!("coinbase", "product-btc-usd")),
            reply(eth_btc),
        ],
    );
    let ad = adapter(&tk, "coinbase");
    let cur = HistoryCursor {
        now_ms: 1_689_206_400_000,
        ..Default::default()
    };
    let b = ad.history(&acct("coinbase"), &cur).await.unwrap();
    assert_eq!(b.source, "fills");
    assert_eq!(b.fills.len(), 5);
    let realized: f64 = b.fills.iter().map(|f| f.realized).sum();
    let fees: f64 = b.fills.iter().map(|f| f.fee).sum();
    assert!((realized - 67.0).abs() < 1e-9, "{realized}");
    assert!((fees - -7.05).abs() < 1e-9, "{fees}");
    assert!(b.income.is_empty());
    // The fills endpoint was asked for everything; the book is in the plugin's store now.
    let first = &tk.transport.sent_to("api.coinbase.com")[0];
    assert!(
        first.url.contains("/orders/historical/fills?limit=100"),
        "{}",
        first.url
    );
    assert!(!first.url.contains("start_sequence_timestamp"));
    // Next sync: the store has the fills, so the replay resumes at its cursor and hands nothing twice.
    tk.transport.clear();
    tk.transport
        .reply("api.coinbase.com", reply(fx!("coinbase", "fills")));
    let last = b.fills.iter().map(|f| f.ts).max();
    let again = ad
        .history(
            &acct("coinbase"),
            &HistoryCursor {
                last_fill_ms: last,
                ..cur.clone()
            },
        )
        .await
        .unwrap();
    assert!(again.fills.is_empty(), "{:?}", again.fills);
    let next = &tk.transport.sent_to("api.coinbase.com")[0];
    assert!(
        next.url.contains("start_sequence_timestamp=2023-07-12T15"),
        "{}",
        next.url
    );
    // A store that lost them gets the whole replay again.
    let lost = ad.history(&acct("coinbase"), &cur).await.unwrap();
    assert_eq!(lost.fills.len(), 5);
    assert_never_seen(&tk, &pem_lines()).await;
}

#[tokio::test]
async fn coinbase_stream_subscribes_with_signed_jwts_through_the_kernel() {
    let tk = kernel("exchange.coinbase", CB_PERMS, Exchange::Coinbase).await;
    tk.transport
        .reply("api.coinbase.com", reply(fx!("coinbase", "product-bit")));
    tk.ws
        .script("advanced-trade-ws-user.coinbase.com", |frame| {
            if frame.contains("\"channel\":\"user\"") {
                vec![
                    fx!("coinbase", "ws-user-snapshot").into(),
                    fx!("coinbase", "ws-user-update").into(),
                ]
            } else {
                vec![]
            }
        });
    let (tx, mut rx) = mpsc::channel(16);
    let ad = adapter(&tk, "coinbase");
    let _ = tokio::time::timeout(Duration::from_secs(5), ad.stream(&acct("coinbase"), 0, tx)).await;
    let frames = tk.ws.frames();
    assert_eq!(frames.len(), 2);
    for (host, f) in &frames {
        assert_eq!(host, "advanced-trade-ws-user.coinbase.com");
        let v: serde_json::Value = serde_json::from_str(f).unwrap();
        let claims = verify_jwt(&format!("Bearer {}", v["jwt"].as_str().unwrap()));
        assert!(claims.get("uri").is_none());
    }
    let mut orders = 0;
    let mut account = 0;
    while let Ok(e) = rx.try_recv() {
        match e {
            StreamEvent::Order(_) => orders += 1,
            StreamEvent::AccountChanged => account += 1,
            _ => {}
        }
    }
    assert_eq!((orders, account), (2, 1));
    assert_never_seen(&tk, &pem_lines()).await;
}

#[tokio::test]
async fn coinbase_hosts_outside_the_manifest_are_refused() {
    let tk = kernel(
        "exchange.coinbase",
        "[permissions]\nnet = [\"advanced-trade-ws-user.coinbase.com\"]\nsecrets = [\"sign:exchange\"]\n[provides]\nservices = [\"exchange:coinbase\"]",
        Exchange::Coinbase,
    )
    .await;
    let e = adapter(&tk, "coinbase")
        .view(&acct("coinbase"))
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("net:api.coinbase.com"), "{e:#}");
    assert!(tk.transport.sent().is_empty());
}

fn kraken_authent(post: &str, nonce: &str, path: &str) -> String {
    let digest = Sha256::digest(format!("{post}{nonce}{path}").as_bytes());
    base64::engine::general_purpose::STANDARD
        .encode(hmac_sha512_b64key(KR_SECRET.as_bytes(), &digest).unwrap())
}

#[tokio::test]
async fn kraken_requests_are_signed_by_the_vault() {
    let tk = kernel("exchange.kraken", KR_PERMS, Exchange::Kraken).await;
    tk.transport.reply(
        "futures.kraken.com",
        reply(fx!("kraken", "key-check-read-only")),
    );
    let check = adapter(&tk, "kraken")
        .check_key(&acct("kraken"))
        .await
        .unwrap();
    assert!(check.read_only, "{check:?}");
    let s = &tk.transport.sent_to("futures.kraken.com")[0];
    assert_eq!(
        s.url,
        "https://futures.kraken.com/api/auth/v1/api-keys/v3/check"
    );
    assert_eq!(s.header("APIKey"), Some("KRAKEN-PUBLIC"));
    let nonce = s.header("Nonce").unwrap();
    assert_eq!(
        s.header("Authent"),
        Some(kraken_authent("", nonce, "/api/auth/v1/api-keys/v3/check").as_str())
    );
    assert_never_seen(&tk, &[KR_SECRET.to_string()]).await;
}

#[tokio::test]
async fn kraken_full_access_key_is_refused() {
    let tk = kernel("exchange.kraken", KR_PERMS, Exchange::Kraken).await;
    tk.transport.reply(
        "futures.kraken.com",
        reply(fx!("kraken", "key-check-full-access")),
    );
    let check = adapter(&tk, "kraken")
        .check_key(&acct("kraken"))
        .await
        .unwrap();
    assert!(!check.read_only);
    assert!(
        check.problems.iter().any(|p| p.contains("trade")),
        "{check:?}"
    );
    assert!(
        check
            .issues
            .iter()
            .any(|i| i.code == "can_trade" && i.venue == "kraken"),
        "{check:?}"
    );
}

#[tokio::test]
async fn kraken_history_reads_executions_and_the_account_log() {
    let tk = kernel("exchange.kraken", KR_PERMS, Exchange::Kraken).await;
    tk.transport.queue(
        "futures.kraken.com",
        vec![
            reply(fx!("kraken", "executions")),
            reply(fx!("kraken", "account-log")),
        ],
    );
    let b = adapter(&tk, "kraken")
        .history(
            &acct("kraken"),
            &HistoryCursor {
                now_ms: 1_700_000_000_000,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!((b.source.as_str(), b.fills.len()), ("fills", 2));
    assert_eq!(b.income_cursor, Some(1_700_000_000_000));
    assert!((b.fills[1].realized - 500.0).abs() < 1e-9);
    assert!((b.fills.iter().map(|f| f.fee).sum::<f64>() - -30.25).abs() < 1e-9);
    let funding: f64 = b
        .income
        .iter()
        .filter(|i| i.kind == IncomeKind::Funding)
        .map(|i| i.amount)
        .sum();
    assert!((funding - -3.0).abs() < 1e-9, "{funding}");
    assert!(b
        .income
        .iter()
        .any(|i| i.kind == IncomeKind::LiquidationFee));
    let sent = tk.transport.sent_to("futures.kraken.com");
    assert!(sent[0]
        .url
        .starts_with("https://futures.kraken.com/api/history/v3/executions?"));
    assert!(sent[1]
        .url
        .starts_with("https://futures.kraken.com/api/history/v3/account-log?"));
    // GET requests sign the query string.
    let q = sent[1].url.split_once('?').unwrap().1;
    assert_eq!(
        sent[1].header("Authent"),
        Some(
            kraken_authent(
                q,
                sent[1].header("Nonce").unwrap(),
                "/api/history/v3/account-log"
            )
            .as_str()
        )
    );
}

#[tokio::test]
async fn kraken_stream_answers_the_challenge_from_the_vault() {
    let tk = kernel("exchange.kraken", KR_PERMS, Exchange::Kraken).await;
    tk.ws.script("futures.kraken.com", |frame| {
        if frame.contains("\"event\":\"challenge\"") {
            vec![r#"{"event":"challenge","message":"c100b894-1729-464d-ace1-52dbce11db42"}"#.into()]
        } else if frame.contains("\"feed\":\"open_orders\"") {
            vec![
                fx!("kraken", "ws-open-orders-snapshot").into(),
                fx!("kraken", "ws-open-orders-new").into(),
            ]
        } else if frame.contains("\"feed\":\"fills\"") {
            vec![fx!("kraken", "ws-fills-liquidation").into()]
        } else {
            vec![]
        }
    });
    let (tx, mut rx) = mpsc::channel(16);
    let ad = adapter(&tk, "kraken");
    let _ = tokio::time::timeout(Duration::from_secs(5), ad.stream(&acct("kraken"), 0, tx)).await;
    let frames: Vec<serde_json::Value> = tk
        .ws
        .frames()
        .iter()
        .map(|(_, f)| serde_json::from_str(f).unwrap())
        .collect();
    assert_eq!(frames[0]["event"], "challenge");
    assert_eq!(frames[0]["api_key"], "KRAKEN-PUBLIC");
    for f in &frames[1..3] {
        assert_eq!(f["event"], "subscribe");
        assert_eq!(
            f["original_challenge"],
            "c100b894-1729-464d-ace1-52dbce11db42"
        );
        // The documented signed challenge for this challenge and secret.
        assert_eq!(
            f["signed_challenge"],
            "4JEpF3ix66GA2B+ooK128Ift4XQVtc137N9yeg4Kqsn9PI0Kpzbysl9M1IeCEdjg0zl00wkVqcsnG4bmnlMb3A=="
        );
    }
    let mut orders = 0;
    let mut account = 0;
    while let Ok(e) = rx.try_recv() {
        match e {
            StreamEvent::Order(_) => orders += 1,
            StreamEvent::AccountChanged => account += 1,
            _ => {}
        }
    }
    assert!(
        orders >= 2 && account >= 1,
        "orders {orders}, account {account}"
    );
    assert_never_seen(&tk, &[KR_SECRET.to_string()]).await;
}

// ------------------------------------------------------------------ Kraken Unified WebSocket (from 1 March 2027)

const KR_UWS_PERMS: &str = "[permissions]\nnet = [\"futures.kraken.com\", \"api.kraken.com\", \"uws.kraken.com\"]\nsecrets = [\"sign:exchange\"]\n[provides]\nservices = [\"exchange:kraken\"]";
/// The private key of Kraken's documented Spot REST signing example.
const KR_WS_SECRET: &str =
    "kQH5HW/8p1uGOVjbgWA7FunAmGO8lsSUXNsu3eow76sz84Q18fWxnyRzBHCd3pd5nE9qa99HAZtuZuj6F1huXg==";

async fn kraken_uws_kernel() -> TestKernel {
    let tk = kernel("exchange.kraken", KR_UWS_PERMS, Exchange::Kraken).await;
    tk.resolver.set("api.kraken.com", &["93.184.216.37"]);
    tk.resolver.set("uws.kraken.com", &["93.184.216.38"]);
    tk.secrets.insert("exchange/7/ws_key", b"KRAKEN-WS-PUBLIC");
    tk.secrets
        .insert("exchange/7/ws_secret", KR_WS_SECRET.as_bytes());
    tk
}

fn uws_acct() -> ExchangeAccount {
    ExchangeAccount {
        id: 7,
        exchange: "kraken".into(),
        kind: sealpilot_exchange::kraken::KIND_UWS.into(),
    }
}

/// `API-Sign` of a Spot REST request, computed here from the documented algorithm.
fn kraken_spot_sign(path: &str, body: &str) -> String {
    let nonce = body
        .split('&')
        .find_map(|kv| kv.strip_prefix("nonce="))
        .unwrap();
    let mut m = path.as_bytes().to_vec();
    m.extend_from_slice(&Sha256::digest(format!("{nonce}{body}").as_bytes()));
    base64::engine::general_purpose::STANDARD
        .encode(hmac_sha512_b64key(KR_WS_SECRET.as_bytes(), &m).unwrap())
}

#[test]
fn kraken_streams_switch_at_the_deadline() {
    use sealpilot_exchange::kraken::{KIND_UWS, KRAKEN_UWS, KRAKEN_WS, LEGACY_WS_END_MS};
    let before = LEGACY_WS_END_MS - 1;
    assert_eq!(crate::kraken_urls("kraken", before), vec![KRAKEN_WS]);
    assert!(crate::kraken_urls("kraken", LEGACY_WS_END_MS).is_empty());
    assert_eq!(crate::kraken_urls(KIND_UWS, before), vec![KRAKEN_UWS]);
    assert_eq!(
        crate::kraken_urls(KIND_UWS, LEGACY_WS_END_MS),
        vec![KRAKEN_UWS]
    );
}

#[tokio::test]
async fn kraken_unified_stream_signs_the_token_request_with_the_ws_key() {
    let tk = kraken_uws_kernel().await;
    tk.transport
        .reply("api.kraken.com", reply(fx!("kraken/uws", "token")));
    tk.ws.script("uws.kraken.com", |frame| {
        if frame.contains("\"channel\":\"executions\"") {
            vec![
                fx!("kraken/uws", "subscribe-ack").into(),
                fx!("kraken/uws", "snapshot").into(),
                fx!("kraken/uws", "executions-new").into(),
                fx!("kraken/uws", "liquidation").into(),
            ]
        } else {
            vec![]
        }
    });
    let ad = adapter(&tk, "kraken");
    assert_eq!(ad.streams(&uws_acct()), 1);
    let (tx, mut rx) = mpsc::channel(16);
    let _ = tokio::time::timeout(Duration::from_secs(5), ad.stream(&uws_acct(), 0, tx)).await;
    let s = &tk.transport.sent_to("api.kraken.com")[0];
    assert_eq!(s.method, "POST");
    assert_eq!(s.url, "https://api.kraken.com/0/private/GetWebSocketsToken");
    assert_eq!(s.header("API-Key"), Some("KRAKEN-WS-PUBLIC"));
    let body = String::from_utf8(s.body.clone()).unwrap();
    assert!(body.starts_with("nonce="), "{body}");
    assert_eq!(
        s.header("API-Sign"),
        Some(kraken_spot_sign("/0/private/GetWebSocketsToken", &body).as_str())
    );
    // Nothing goes to the retired endpoint.
    assert!(tk.ws.opened().iter().all(|o| o.host == "uws.kraken.com"));
    let frames: Vec<serde_json::Value> = tk
        .ws
        .frames()
        .iter()
        .map(|(_, f)| serde_json::from_str(f).unwrap())
        .collect();
    assert_eq!(frames[0]["params"]["channel"], "executions");
    assert_eq!(frames[0]["params"]["asset_class"], "derivatives");
    assert_eq!(
        frames[0]["params"]["token"],
        "1Dwc4lzSwNWOAwkMdqhssNNFhs1ed606d1WcF3XfEMw"
    );
    let (mut orders, mut liquidations, mut account) = (0, 0, 0);
    while let Ok(e) = rx.try_recv() {
        match e {
            StreamEvent::Order(o) if o.liquidation => liquidations += 1,
            StreamEvent::Order(_) => orders += 1,
            StreamEvent::AccountChanged => account += 1,
            _ => {}
        }
    }
    assert_eq!((orders, liquidations, account), (1, 1, 1));
    assert_never_seen(&tk, &[KR_SECRET.to_string(), KR_WS_SECRET.to_string()]).await;
}

#[tokio::test]
async fn kraken_unified_stream_without_a_ws_key_is_refused() {
    let tk = kernel("exchange.kraken", KR_UWS_PERMS, Exchange::Kraken).await;
    let (tx, _rx) = mpsc::channel(16);
    let e = adapter(&tk, "kraken")
        .stream(&uws_acct(), 0, tx)
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("no WebSocket key"), "{e:#}");
    assert!(tk.transport.sent().is_empty());
}

#[tokio::test]
async fn kraken_ws_key_must_be_read_only_too() {
    let denied = || reply(fx!("kraken/uws", "permission-denied"));
    // Token issued, the validate-only order and the withdrawal addresses refused: accepted.
    let tk = kraken_uws_kernel().await;
    tk.transport.reply(
        "futures.kraken.com",
        reply(fx!("kraken", "key-check-read-only")),
    );
    tk.transport.queue(
        "api.kraken.com",
        vec![reply(fx!("kraken/uws", "token")), denied(), denied()],
    );
    let ad = adapter(&tk, "kraken");
    let c = ad.check_key(&acct("kraken")).await.unwrap();
    assert!(c.read_only, "{c:?}");
    assert_eq!(c.account_kind, "kraken_uws");
    let sent = tk.transport.sent_to("api.kraken.com");
    let paths: Vec<&str> = sent.iter().map(|s| s.url.as_str()).collect();
    assert_eq!(
        paths,
        [
            "https://api.kraken.com/0/private/GetWebSocketsToken",
            "https://api.kraken.com/0/private/AddOrder",
            "https://api.kraken.com/0/private/WithdrawAddresses"
        ]
    );
    // The order probe is validate-only.
    assert!(String::from_utf8(sent[1].body.clone())
        .unwrap()
        .contains("validate=true"));
    // A WebSocket key that can trade is refused, with the kraken.com advice.
    let tk = kraken_uws_kernel().await;
    tk.transport.reply(
        "futures.kraken.com",
        reply(fx!("kraken", "key-check-read-only")),
    );
    tk.transport.queue(
        "api.kraken.com",
        vec![
            reply(fx!("kraken/uws", "token")),
            reply(fx!("kraken/uws", "add-order-validated")),
            denied(),
        ],
    );
    let c = adapter(&tk, "kraken")
        .check_key(&acct("kraken"))
        .await
        .unwrap();
    assert!(!c.read_only);
    assert_eq!(c.issues[0].code, "can_trade");
    assert_eq!(c.issues[0].venue, "kraken_ws");
    // Without a WebSocket key only the Derivatives key is checked.
    let tk = kernel("exchange.kraken", KR_UWS_PERMS, Exchange::Kraken).await;
    tk.transport.reply(
        "futures.kraken.com",
        reply(fx!("kraken", "key-check-read-only")),
    );
    let c = adapter(&tk, "kraken")
        .check_key(&acct("kraken"))
        .await
        .unwrap();
    assert!(c.read_only && c.account_kind == "kraken");
    assert!(tk.transport.sent_to("api.kraken.com").is_empty());
}
