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

// ------------------------------------------------------------------------------------------ Bitget, Deribit

const BITGET_PERMS: &str = "[permissions]\nnet = [\"api.bitget.com\", \"ws.bitget.com\"]\nsecrets = [\"sign:exchange\"]\n[provides]\nservices = [\"exchange:bitget\"]";
const DERIBIT_PERMS: &str = "[permissions]\nnet = [\"www.deribit.com\"]\nsecrets = [\"sign:exchange\"]\n[provides]\nservices = [\"exchange:deribit\"]";

async fn venue_kernel(id: &str, ex: Exchange, perms: &str, hosts: &[(&str, &str)]) -> TestKernel {
    let m = Manifest::parse(&manifest_toml(id, perms)).unwrap().leak();
    let tk = test_kernel()
        .plugin(crate::plugin(m, ex))
        .start()
        .await
        .unwrap();
    tk.enable(id).await.unwrap();
    for (h, ip) in hosts {
        tk.resolver.set(h, &[ip]);
    }
    tk.secrets.insert("exchange/7/key", b"PUBKEY");
    tk.secrets.insert("exchange/7/secret", b"TOPSECRET-123");
    tk.secrets.insert("exchange/7/passphrase", b"PASS-PHRASE-9");
    tk
}

async fn bitget_kernel() -> TestKernel {
    venue_kernel(
        "exchange.bitget",
        Exchange::Bitget,
        BITGET_PERMS,
        &[
            ("api.bitget.com", "93.184.216.36"),
            ("ws.bitget.com", "93.184.216.37"),
        ],
    )
    .await
}

async fn deribit_kernel() -> TestKernel {
    venue_kernel(
        "exchange.deribit",
        Exchange::Deribit,
        DERIBIT_PERMS,
        &[("www.deribit.com", "93.184.216.38")],
    )
    .await
}

fn named(tk: &TestKernel, name: &str) -> Arc<dyn ExchangeAdapter> {
    tk.services_of::<dyn ExchangeAdapter>()
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, a)| a)
        .expect("adapter")
}

fn account(exchange: &str, kind: &str) -> ExchangeAccount {
    ExchangeAccount {
        id: 7,
        exchange: exchange.into(),
        kind: kind.into(),
    }
}

fn ok(body: &str) -> Reply {
    Reply {
        body: body.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn bitget_requests_are_signed_by_the_vault_and_get_the_passphrase_from_the_kernel() {
    let tk = bitget_kernel().await;
    tk.transport.queue(
        "api.bitget.com",
        vec![
            Reply {
                status: 400,
                body: r#"{"code":"40084","msg":"classic account"}"#.into(),
                ..Default::default()
            },
            ok(r#"{"code":"00000","data":{"authorities":["cpor","coor"],"ips":"1.2.3.4"}}"#),
        ],
    );
    let check = named(&tk, "bitget")
        .check_key(&account("bitget", ""))
        .await
        .unwrap();
    assert!(check.read_only, "{check:?}");
    assert_eq!(check.account_kind, "bitget");
    assert_eq!(check.ip_restricted, Some(true));
    let sent = tk.transport.sent_to("api.bitget.com");
    assert_eq!(sent.len(), 2);
    let s = &sent[1];
    assert_eq!(s.header("ACCESS-KEY"), Some("PUBKEY"));
    assert_eq!(s.header("ACCESS-PASSPHRASE"), Some("PASS-PHRASE-9"));
    let ts = s.header("ACCESS-TIMESTAMP").unwrap();
    let want = base64::engine::general_purpose::STANDARD.encode(hmac_sha256(
        b"TOPSECRET-123",
        format!("{ts}GET/api/v2/spot/account/info").as_bytes(),
    ));
    assert_eq!(s.header("ACCESS-SIGN"), Some(want.as_str()));
    assert!(sent
        .iter()
        .all(|s| s.method == "GET" && !s.url.contains("TOPSECRET")));
    assert_no_secret_in_audit(&tk).await;
}

#[tokio::test]
async fn bitget_keys_that_can_trade_or_withdraw_are_refused() {
    let tk = bitget_kernel().await;
    tk.transport.queue(
        "api.bitget.com",
        vec![
            ok(r#"{"code":"00000","data":{"accountMode":"unified"}}"#),
            ok(r#"{"code":"00000","data":{"permType":"read-and-write","permissions":["uta_mgt","uta_trade","withdraw"],"ips":""}}"#),
        ],
    );
    let check = named(&tk, "bitget")
        .check_key(&account("bitget", ""))
        .await
        .unwrap();
    assert!(!check.read_only);
    assert_eq!(check.account_kind, "bitget_uta");
    assert_eq!(check.problems.len(), 2, "{:?}", check.problems);
    let codes: Vec<&str> = check.issues.iter().map(|i| i.code.as_str()).collect();
    assert_eq!(codes, ["not_read_only", "can_withdraw"]);
    assert!(check.issues.iter().all(|i| i.venue == "bitget"));
    assert_eq!(check.issues[0].detail.as_deref(), Some("read-and-write"));
    assert_eq!(
        check.issues[1].text, check.problems[1],
        "the text is the English fallback"
    );
    assert_eq!(check.ip_restricted, Some(false));
}

#[tokio::test]
async fn bitget_stream_logs_in_through_the_kernel() {
    let tk = bitget_kernel().await;
    tk.ws.script("ws.bitget.com", |frame| {
        if frame.contains("\"login\"") {
            vec![r#"{"event":"login","code":"0","msg":""}"#.into()]
        } else if frame.contains("subscribe") {
            vec![r#"{"action":"snapshot","arg":{"instType":"UTA","topic":"order"},"data":[{"category":"usdt-futures","symbol":"BTCUSDT","orderId":"1","side":"buy","orderStatus":"filled","qty":"0.001","cumExecQty":"0.001","avgPrice":"83131.5","orderType":"market","updatedTime":"1"}],"ts":1}"#.into()]
        } else {
            vec![]
        }
    });
    let ad = named(&tk, "bitget");
    let a = account("bitget", "bitget_uta");
    assert_eq!(ad.streams(&a), 1);
    assert_eq!(ad.streams(&account("bitget", "spot")), 0);
    let (tx, mut rx) = mpsc::channel(8);
    tokio::time::timeout(Duration::from_secs(5), ad.stream(&a, 0, tx))
        .await
        .expect("the fake ends the stream")
        .ok();
    let opened = tk.ws.opened();
    assert!(
        format!("{opened:?}").contains("/v3/ws/private"),
        "{opened:?}"
    );
    let frames = tk.ws.frames();
    let login = &frames[0].1;
    assert!(
        login.contains("\"passphrase\":\"PASS-PHRASE-9\""),
        "{login}"
    );
    assert!(login.contains("\"apiKey\":\"PUBKEY\"") && !login.contains("TOPSECRET"));
    let v: serde_json::Value = serde_json::from_str(login).unwrap();
    let ts = v["args"][0]["timestamp"].as_str().unwrap();
    let want = base64::engine::general_purpose::STANDARD.encode(hmac_sha256(
        b"TOPSECRET-123",
        format!("{ts}GET/user/verify").as_bytes(),
    ));
    assert_eq!(v["args"][0]["sign"], want);
    assert!(matches!(rx.try_recv(), Ok(StreamEvent::Order(o)) if o.status == "filled"));
    assert_no_secret_in_audit(&tk).await;
}

#[tokio::test]
async fn deribit_requests_are_signed_by_the_vault() {
    let tk = deribit_kernel().await;
    tk.transport.reply(
        "www.deribit.com",
        ok(r#"{"jsonrpc":"2.0","id":1,"result":[{"instrument_name":"BTC-PERPETUAL","kind":"future","direction":"buy","size":50,"size_currency":0.006687487,"average_price":7440.18,"mark_price":7476.65,"index_price":7466.79,"floating_profit_loss":0,"leverage":35.6}]}"#),
    );
    let v = named(&tk, "deribit")
        .view(&account("deribit", "deribit"))
        .await
        .unwrap();
    assert_eq!(v.positions.len(), 1);
    let sent = tk.transport.sent_to("www.deribit.com");
    let s = &sent[0];
    let auth = s.header("Authorization").unwrap();
    let fields: std::collections::HashMap<&str, &str> = auth
        .strip_prefix("deri-hmac-sha256 ")
        .unwrap()
        .split(',')
        .filter_map(|p| p.split_once('='))
        .collect();
    assert_eq!(fields["id"], "PUBKEY");
    let uri = &s.url["https://www.deribit.com".len()..];
    let want = hex::encode(hmac_sha256(
        b"TOPSECRET-123",
        format!("{}\n{}\nGET\n{uri}\n\n", fields["ts"], fields["nonce"]).as_bytes(),
    ));
    assert_eq!(fields["sig"], want);
    assert!(s.header("ACCESS-PASSPHRASE").is_none());
    assert!(sent
        .iter()
        .all(|s| s.method == "GET" && !s.url.contains("TOPSECRET")));
    assert_no_secret_in_audit(&tk).await;
}

#[tokio::test]
async fn deribit_keys_with_write_scopes_are_refused() {
    let tk = deribit_kernel().await;
    tk.transport.reply(
        "www.deribit.com",
        ok(r#"{"jsonrpc":"2.0","id":1,"result":{"access_token":"t","scope":"connection mainaccount account:read trade:read_write wallet:read expires:60","token_type":"bearer"}}"#),
    );
    let ad = named(&tk, "deribit");
    let check = ad.check_key(&account("deribit", "")).await.unwrap();
    assert!(!check.read_only);
    assert!(
        check.problems[0].contains("trade:read_write"),
        "{:?}",
        check.problems
    );
    assert_eq!(check.issues[0].code, "extra_permissions");
    assert_eq!(check.issues[0].venue, "deribit");
    assert_eq!(check.issues[0].detail.as_deref(), Some("trade:read_write"));
    assert_eq!(check.account_kind, "deribit");
    let s = &tk.transport.sent_to("www.deribit.com")[0];
    assert!(s
        .url
        .contains("/api/v2/public/auth?grant_type=client_signature&client_id=PUBKEY"));
    assert!(!s.url.contains("TOPSECRET"));
    // Read scopes only: accepted.
    tk.transport.reply(
        "www.deribit.com",
        ok(r#"{"jsonrpc":"2.0","id":1,"result":{"access_token":"t","scope":"connection account:read trade:read wallet:read expires:60"}}"#),
    );
    assert!(
        ad.check_key(&account("deribit", ""))
            .await
            .unwrap()
            .read_only
    );
}

#[tokio::test]
async fn deribit_stream_logs_in_through_the_kernel() {
    let tk = deribit_kernel().await;
    tk.ws.script("www.deribit.com", |frame| {
        let v: serde_json::Value = serde_json::from_str(frame).unwrap();
        match v["method"].as_str().unwrap_or("") {
            "public/auth" => vec![r#"{"jsonrpc":"2.0","id":1,"result":{"access_token":"t","scope":"connection account:read trade:read"}}"#.into()],
            "private/subscribe" => vec![r#"{"jsonrpc":"2.0","method":"subscription","params":{"channel":"user.orders.any.any.raw","data":{"instrument_name":"BTC-PERPETUAL","order_state":"open","order_type":"limit","direction":"buy","price":10542.68,"amount":200,"filled_amount":0,"order_id":"6","last_update_timestamp":1}}}"#.into()],
            _ => vec![],
        }
    });
    let ad = named(&tk, "deribit");
    let a = account("deribit", "deribit");
    assert_eq!(ad.streams(&a), 1);
    let (tx, mut rx) = mpsc::channel(8);
    tokio::time::timeout(Duration::from_secs(5), ad.stream(&a, 0, tx))
        .await
        .expect("the fake ends the stream")
        .ok();
    let frames = tk.ws.frames();
    let auth: serde_json::Value = serde_json::from_str(&frames[0].1).unwrap();
    let p = &auth["params"];
    assert_eq!(p["client_id"], "PUBKEY");
    assert_eq!(p["scope"], "account:read trade:read");
    let want = hex::encode(hmac_sha256(
        b"TOPSECRET-123",
        format!("{}\n{}\n", p["timestamp"], p["nonce"].as_str().unwrap()).as_bytes(),
    ));
    assert_eq!(p["signature"], want);
    assert!(frames.iter().all(|(_, f)| !f.contains("TOPSECRET")));
    assert!(matches!(rx.try_recv(), Ok(StreamEvent::Order(o)) if o.inst == "BTC-PERPETUAL"));
    assert_no_secret_in_audit(&tk).await;
}

#[tokio::test]
async fn deribit_history_is_fill_based_and_keeps_options_out() {
    use sealpilot_kernel::exchange::HistoryCursor;
    let tk = deribit_kernel().await;
    tk.transport.queue(
        "www.deribit.com",
        vec![
            ok(r#"{"jsonrpc":"2.0","id":1,"result":{"summaries":[{"currency":"BTC","equity":1.5}]}}"#),
            ok(r#"{"jsonrpc":"2.0","id":1,"result":{"trades":[
                {"instrument_name":"BTC-27MAY20-8750-C","direction":"sell","amount":1,"price":0.028,"index_price":8993.47,"fee":0.0004,"fee_currency":"BTC","trade_id":"o1","timestamp":10},
                {"instrument_name":"BTC-PERPETUAL","direction":"sell","amount":100,"price":40000,"index_price":40000,"fee":0.000002,"fee_currency":"BTC","profit_loss":-0.0005,"order_type":"liquidation","liquidity":"T","trade_id":"f1","timestamp":20}],"has_more":false}}"#),
            ok(r#"{"jsonrpc":"2.0","id":1,"result":{"logs":[{"id":5,"type":"settlement","currency":"BTC","instrument_name":"BTC-PERPETUAL","interest_pl":0.00001,"price":40000,"price_currency":"USD","timestamp":15}],"continuation":null}}"#),
        ],
    );
    let b = named(&tk, "deribit")
        .history(
            &account("deribit", "deribit"),
            &HistoryCursor {
                now_ms: 1_000_000,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(b.source, "fills");
    assert_eq!(b.income_cursor, Some(1_000_000));
    assert_eq!(b.fills.len(), 1, "the option trade is left out");
    assert!((b.fills[0].realized - -20.0).abs() < 1e-9);
    assert!((b.fills[0].fee - -0.08).abs() < 1e-9);
    // Funding converted at the perpetual's USD price, and the liquidation marker.
    assert_eq!(b.income.len(), 2);
    assert!(b.income.iter().any(|i| (i.amount - 0.4).abs() < 1e-9));
    assert!(b
        .income
        .iter()
        .any(|i| i.tx_id == "deribit-liq-f1" && i.amount == 0.0));
}
