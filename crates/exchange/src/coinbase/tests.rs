//! Fixtures in `fixtures/coinbase` are built from the documented response schemas and their example values
//! (docs.cdp.coinbase.com prints schemas, not response bodies): the `List Fills` example fill is the first fill
//! of `fills.json`, the `Get Public Product Candles` example is the second candle, the `List Orders` example
//! configuration is the first order.

use super::*;
use p256::ecdsa::signature::{Signer, Verifier};
use sealpilot_core::trips::build_trips;

fn fx(name: &str) -> Value {
    let s = match name {
        "key-permissions-view" => include_str!("../../fixtures/coinbase/key-permissions-view.json"),
        "key-permissions-trade" => {
            include_str!("../../fixtures/coinbase/key-permissions-trade.json")
        }
        "cfm-positions" => include_str!("../../fixtures/coinbase/cfm-positions.json"),
        "portfolio-breakdown" => include_str!("../../fixtures/coinbase/portfolio-breakdown.json"),
        "product-bit" => include_str!("../../fixtures/coinbase/product-bit.json"),
        "product-btc-usd" => include_str!("../../fixtures/coinbase/product-btc-usd.json"),
        "orders-open" => include_str!("../../fixtures/coinbase/orders-open.json"),
        "fills" => include_str!("../../fixtures/coinbase/fills.json"),
        "candles" => include_str!("../../fixtures/coinbase/candles.json"),
        "ws-user-update" => include_str!("../../fixtures/coinbase/ws-user-update.json"),
        "ws-user-snapshot" => include_str!("../../fixtures/coinbase/ws-user-snapshot.json"),
        other => panic!("no fixture {other}"),
    };
    serde_json::from_str(s).unwrap()
}

fn arr(v: &Value, k: &str) -> Vec<Value> {
    v.get(k).and_then(Value::as_array).cloned().unwrap()
}

fn products() -> HashMap<String, Product> {
    let mut m = HashMap::new();
    m.insert(
        "BIT-28JUL23-CDE".into(),
        coinbase_product(&fx("product-bit")),
    );
    m.insert("BTC-USD".into(), coinbase_product(&fx("product-btc-usd")));
    m.insert(
        "ETH-BTC".into(),
        Product {
            futures: false,
            contract_size: 1.0,
            quote: "BTC".into(),
        },
    );
    m
}

/// The RFC 6979 A.2.5 P-256 key.
fn signing_key() -> p256::ecdsa::SigningKey {
    let x =
        hex::decode("c9afa9d845ba75166b5c215767b1d6934e50c3db36e89b127b8a622b120f6721").unwrap();
    p256::ecdsa::SigningKey::from_slice(&x).unwrap()
}

struct TestKeys;

#[async_trait::async_trait]
impl Keys for TestKeys {
    fn account(&self) -> i64 {
        1
    }
    fn key(&self) -> &str {
        "organizations/org-1/apiKeys/key-1"
    }
    async fn hmac_sha256(&self, _: &[u8]) -> Result<[u8; 32], ExchangeError> {
        Err(ExchangeError::Missing("hmac"))
    }
    async fn hmac_sha512(&self, _: &[u8]) -> Result<Vec<u8>, ExchangeError> {
        Err(ExchangeError::Missing("hmac"))
    }
    async fn es256(&self, msg: &[u8]) -> Result<[u8; 64], ExchangeError> {
        let sig: p256::ecdsa::Signature = signing_key().sign(msg);
        let mut out = [0u8; 64];
        out.copy_from_slice(&sig.to_bytes());
        Ok(out)
    }
}

fn decode(part: &str) -> Value {
    let b = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(part)
        .unwrap();
    serde_json::from_slice(&b).unwrap()
}

#[tokio::test]
async fn rest_and_websocket_jwts_follow_the_documented_shape_and_verify() {
    let uri = "GET api.coinbase.com/api/v3/brokerage/accounts";
    let jwt = coinbase_jwt(&TestKeys, Some(uri)).await.unwrap();
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3);
    let h = decode(parts[0]);
    assert_eq!(h["alg"], "ES256");
    assert_eq!(h["typ"], "JWT");
    assert_eq!(h["kid"], "organizations/org-1/apiKeys/key-1");
    assert_eq!(h["nonce"].as_str().unwrap().len(), 32);
    let c = decode(parts[1]);
    assert_eq!(
        (c["iss"].as_str(), c["sub"].as_str(), c["uri"].as_str()),
        (
            Some("cdp"),
            Some("organizations/org-1/apiKeys/key-1"),
            Some(uri)
        )
    );
    assert_eq!(c["exp"].as_i64().unwrap() - c["nbf"].as_i64().unwrap(), 120);
    let sig = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(parts[2])
        .unwrap();
    let sig = p256::ecdsa::Signature::from_slice(&sig).unwrap();
    signing_key()
        .verifying_key()
        .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig)
        .expect("the signature verifies with the key's public half");
    // A WebSocket JWT has no request URI; every token has its own nonce.
    let ws = coinbase_jwt(&TestKeys, None).await.unwrap();
    let wc = decode(ws.split('.').nth(1).unwrap());
    assert!(wc.get("uri").is_none());
    assert_ne!(decode(ws.split('.').next().unwrap())["nonce"], h["nonce"]);
    let sub: Value =
        serde_json::from_str(&coinbase_subscribe(&TestKeys, "user").await.unwrap()).unwrap();
    assert_eq!(
        (sub["type"].as_str(), sub["channel"].as_str()),
        (Some("subscribe"), Some("user"))
    );
    assert_eq!(sub["jwt"].as_str().unwrap().split('.').count(), 3);
}

#[test]
fn view_only_key_accepted_and_trading_key_refused() {
    let ok = coinbase_key_check(&fx("key-permissions-view"));
    assert!(ok.read_only, "{:?}", ok.problems);
    assert_eq!(
        (ok.account_kind.as_str(), ok.ip_restricted),
        ("coinbase", None)
    );
    let bad = coinbase_key_check(&fx("key-permissions-trade"));
    assert!(!bad.read_only);
    assert_eq!(
        bad.codes(),
        [ProblemCode::CanTrade, ProblemCode::CanTransfer]
    );
    assert!(bad.texts().iter().all(|t| t.contains("only \"View\"")));
    assert_eq!(
        coinbase_key_check(&json!({"can_view": false, "can_trade": false, "can_transfer": false}))
            .codes(),
        [ProblemCode::CannotRead]
    );
    assert!(
        !coinbase_key_check(&json!({})).read_only,
        "a key whose permissions are not reported is refused"
    );
}

#[test]
fn products_positions_orders_stops_and_equity() {
    let p = products();
    assert_eq!(
        p["BIT-28JUL23-CDE"],
        Product {
            futures: true,
            contract_size: 0.01,
            quote: "USD".into()
        }
    );
    assert_eq!(
        p["BTC-USD"],
        Product {
            futures: false,
            contract_size: 1.0,
            quote: "USD".into()
        }
    );
    let ps = coinbase_positions(&arr(&fx("cfm-positions"), "positions"), &p, 9);
    assert_eq!(ps.len(), 1, "a position with no contracts is left out");
    let x = &ps[0];
    assert_eq!(
        (x.inst.as_str(), x.dir, x.entry, x.mark, x.upl),
        ("BIT-28JUL23-CDE", Dir::Long, 30000.0, 30500.0, 25.0)
    );
    assert!((x.qty - 0.05).abs() < 1e-12 && (x.notional - 1525.0).abs() < 1e-9);
    let raw = arr(&fx("orders-open"), "orders");
    let orders = coinbase_orders(&raw, &p, 9);
    assert_eq!(
        (
            orders[0].side.as_str(),
            orders[0].kind.as_str(),
            orders[0].px,
            orders[0].qty
        ),
        ("buy", "limit", 10000.0, 0.001)
    );
    assert_eq!((orders[1].kind.as_str(), orders[1].px), ("stop", 28900.0));
    assert!((orders[1].qty - 0.05).abs() < 1e-12);
    assert_eq!(orders[2].kind, "bracket");
    let stops = coinbase_stops(&raw, &ps, &p, 9);
    assert_eq!(
        stops.len(),
        1,
        "the bracket's stop above the mark of a long is not a stop loss"
    );
    assert_eq!(
        (stops[0].dir, stops[0].trigger, stops[0].frac),
        (Dir::Long, 29000.0, 1.0)
    );
    let eq = fx("portfolio-breakdown");
    assert_eq!(
        eq.pointer("/breakdown/portfolio_balances/total_balance")
            .map(|a| num(a, "value")),
        Some(12345.67)
    );
}

fn ms(s: &str) -> i64 {
    ms_of(s)
}

#[test]
fn replay_gives_closing_fills_their_result_and_fees() {
    let mut book = Book::default();
    let now = ms("2023-07-13T00:00:00Z");
    let fills = book.apply(&arr(&fx("fills"), "fills"), &products(), now);
    // The reversal and the coin-quoted pair are left out.
    assert_eq!(fills.len(), 5);
    let want = [
        (0.001, 0.0, -1.25),
        // Spot cannot go short: the sell is cut to the coins bought (fee pro rata).
        (0.001, 2.0, -1.0),
        (0.05, 0.0, -1.5),
        (0.08, 50.0, -2.4),
        (0.03, 15.0, -0.9),
    ];
    for (f, want) in fills.iter().zip(want) {
        let got = (f.qty, f.realized, f.fee);
        assert!(
            (got.0 - want.0).abs() < 1e-12
                && (got.1 - want.1).abs() < 1e-9
                && (got.2 - want.2).abs() < 1e-12,
            "{got:?} vs {want:?}"
        );
    }
    assert!(fills[0].maker && !fills[1].maker);
    assert_eq!(fills[0].trade_id, "1111-11111-111111");
    assert!(book.lots.values().all(|l| l.qty == 0.0));
    // Trips rebuilt from the fills: real fees, results from the replay.
    let trips = build_trips(&fills, &[]);
    let spot: Vec<_> = trips.iter().filter(|t| t.inst == "BTC-USD").collect();
    assert_eq!(spot.len(), 1);
    assert_eq!(
        (
            spot[0].dir,
            spot[0].entry_px,
            spot[0].exit_px,
            spot[0].gross
        ),
        (Dir::Long, 10000.0, 12000.0, 2.0)
    );
    assert!((spot[0].net - (2.0 - 2.25)).abs() < 1e-9);
    let fut: Vec<_> = trips
        .iter()
        .filter(|t| t.inst == "BIT-28JUL23-CDE")
        .collect();
    assert_eq!(
        fut.len(),
        2,
        "the sell that crosses zero closes the long and opens a short"
    );
    assert_eq!((fut[0].dir, fut[1].dir), (Dir::Long, Dir::Short));
    assert!(
        (fut[0].net - 47.0).abs() < 1e-9 && (fut[1].net - 13.2).abs() < 1e-9,
        "{} {}",
        fut[0].net,
        fut[1].net
    );
    // Daily result and close result from the recent fills (the 2021 spot fills are older than the window).
    assert_eq!(book.recent.len(), 3);
    assert!((book.realized_since(ms("2023-07-11T00:00:00Z")) - 61.7).abs() < 1e-9);
    let c = book
        .close_result("BIT-28JUL23-CDE", ms("2023-07-10T14:00:00Z"))
        .unwrap();
    assert!((c.pnl - 60.2).abs() < 1e-9 && !c.liquidated);
}

#[test]
fn replay_is_incremental_and_restarts_when_handed_fills_were_lost() {
    let raw = arr(&fx("fills"), "fills");
    let now = ms("2023-07-13T00:00:00Z");
    let mut whole = Book::default();
    whole.apply(&raw, &products(), now);
    let mut parts = Book::default();
    let first = parts.apply(&raw[..4], &products(), now);
    assert_eq!(first.len(), 3);
    // The next read starts at the cursor and sees the same fills again: they are skipped.
    let second = parts.apply(&raw, &products(), now);
    assert_eq!(second.len(), 2);
    assert_eq!(parts.lots, whole.lots);
    assert_eq!(parts.pending.len(), 5);
    let handed = parts.hand_over();
    assert_eq!(handed.len(), 5);
    assert!(parts.pending.is_empty());
    assert_eq!(parts.handed_ms, ms("2023-07-12T14:00:00Z"));
    assert!(!parts.needs_restart(Some(ms("2023-07-12T14:00:00Z"))));
    assert!(
        parts.needs_restart(None),
        "the store has none of the handed fills"
    );
    assert!(parts.needs_restart(Some(ms("2021-06-01T10:00:00Z"))));
    // The book survives the plugin's key-value store.
    let back: Book = serde_json::from_value(serde_json::to_value(&parts).unwrap()).unwrap();
    assert_eq!(back, parts);
}

#[test]
fn candles_and_stream_updates() {
    let rows = coinbase_candle_rows(&fx("candles"));
    assert_eq!(
        rows[0],
        [1639508050000.0, 140.21, 140.21, 140.21, 140.21, 56437345.0]
    );
    assert!(rows[0][0] < rows[1][0], "oldest first");
    assert!(coinbase_events(&fx("ws-user-snapshot"), &products()).is_empty());
    let e = coinbase_events(&fx("ws-user-update"), &products());
    let Event::Order(o) = &e[0] else {
        panic!("{e:?}")
    };
    assert_eq!(
        (o.status.as_str(), o.side.as_str(), o.kind.as_str(), o.avg),
        ("filled", "sell", "limit", 31000.0)
    );
    assert!((o.filled - 0.08).abs() < 1e-12 && (o.qty - 0.08).abs() < 1e-12);
    assert_eq!(o.ts, ms("2023-07-11T14:00:00.123Z"));
    let Event::Order(p) = &e[1] else {
        panic!("{e:?}")
    };
    assert_eq!(
        (p.status.as_str(), p.inst.as_str(), p.filled, p.qty),
        ("partial", "BTC-USD", 0.0005, 0.001)
    );
    // The cancelled stop re-reads the stops; the futures fill re-reads the account.
    assert_eq!(&e[2..], &[Event::AlgoChanged, Event::AccountChanged]);
    assert!(
        coinbase_events(&json!({"channel": "heartbeats", "events": []}), &products()).is_empty()
    );
}
