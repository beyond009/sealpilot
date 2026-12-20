//! Fixtures in `fixtures/kraken`: `accounts`, `openpositions`, `openorders`, `fills`, `tickers`, `error` and the
//! `ws-*` files are the examples printed in Kraken's docs (the Derivatives OpenAPI spec and the WebSocket feed
//! pages), unchanged; `candles` is the charts spec's `Candlestick` example. `key-check-*`, `account-log`,
//! `executions`, `openorders-stop` and `ws-fills-liquidation` are built from the documented schemas (the docs
//! print no example for them).

use super::*;
use crate::{Credentials, LocalKeys};
use sealpilot_core::trips::build_trips;

fn fx(name: &str) -> Value {
    let s = match name {
        "accounts" => include_str!("../../fixtures/kraken/accounts.json"),
        "openpositions" => include_str!("../../fixtures/kraken/openpositions.json"),
        "openorders" => include_str!("../../fixtures/kraken/openorders.json"),
        "openorders-stop" => include_str!("../../fixtures/kraken/openorders-stop.json"),
        "tickers" => include_str!("../../fixtures/kraken/tickers.json"),
        "error" => include_str!("../../fixtures/kraken/error.json"),
        "candles" => include_str!("../../fixtures/kraken/candles.json"),
        "key-check-read-only" => include_str!("../../fixtures/kraken/key-check-read-only.json"),
        "key-check-full-access" => include_str!("../../fixtures/kraken/key-check-full-access.json"),
        "account-log" => include_str!("../../fixtures/kraken/account-log.json"),
        "executions" => include_str!("../../fixtures/kraken/executions.json"),
        "ws-challenge" => include_str!("../../fixtures/kraken/ws-challenge.json"),
        "ws-open-orders-snapshot" => {
            include_str!("../../fixtures/kraken/ws-open-orders-snapshot.json")
        }
        "ws-open-orders-new" => include_str!("../../fixtures/kraken/ws-open-orders-new.json"),
        "ws-open-orders-cancel" => include_str!("../../fixtures/kraken/ws-open-orders-cancel.json"),
        "ws-fills-snapshot" => include_str!("../../fixtures/kraken/ws-fills-snapshot.json"),
        "ws-fills-liquidation" => include_str!("../../fixtures/kraken/ws-fills-liquidation.json"),
        other => panic!("no fixture {other}"),
    };
    serde_json::from_str(s).unwrap()
}

fn arr(v: &Value, k: &str) -> Vec<Value> {
    v.get(k).and_then(Value::as_array).cloned().unwrap()
}

/// The secret of the docs' "Sign challenge" example.
const DOC_SECRET: &str =
    "7zxMEF5p/Z8l2p2U7Ghv6x14Af+Fx+92tPgUdVQ748FOIrEoT9bgT+bTRfXc5pz8na+hL/QdrCVG7bh9KpT0eMTm";

fn keys() -> LocalKeys {
    LocalKeys {
        account: 1,
        creds: Credentials {
            key: "CMl2SeSn09Tz+2tWuzPfdaJdsahq6qv5UaexXuQ3SnahDQU/gO3aT+".into(),
            secret: DOC_SECRET.into(),
            passphrase: None,
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn challenge_signature_matches_the_documented_example() {
    let s = kraken_sign_challenge(&keys(), "c100b894-1729-464d-ace1-52dbce11db42")
        .await
        .unwrap();
    assert_eq!(
        s,
        "4JEpF3ix66GA2B+ooK128Ift4XQVtc137N9yeg4Kqsn9PI0Kpzbysl9M1IeCEdjg0zl00wkVqcsnG4bmnlMb3A=="
    );
}

#[tokio::test]
async fn rest_authent_follows_the_documented_steps() {
    // The docs' example inputs (postData, Nonce, endpointPath); the expected values were computed independently
    // (Python hmac, hashlib, base64) with the secret above, as the docs' REST example secret is not valid base64.
    let k = keys();
    let d = kraken_digest(
        "symbol=fi_xbtusd_180615",
        "1415957147987",
        "/derivatives/api/v3/orderbook",
    );
    assert_eq!(
        d,
        kraken_digest(
            "symbol=fi_xbtusd_180615",
            "1415957147987",
            "/api/v3/orderbook"
        )
    );
    assert_eq!(
        b64(&k.hmac_sha512_b64key(&d).await.unwrap()),
        "JHLjN8OUDYaXjHRGT0z4nUvJorORrXoL9omot4BK5ihtp6jKHPHfzX9MrpVjqAgKqGJejoO3gySwoVCMJQlx/Q=="
    );
    // History paths are signed whole; the query is sorted and URL-encoded.
    let qs = kraken_query(&[
        ("since", "0".into()),
        ("sort", "asc".into()),
        ("count", "500".into()),
    ]);
    assert_eq!(qs, "count=500&since=0&sort=asc");
    let d = kraken_digest(&qs, "1415957147987", "/api/history/v3/account-log");
    assert_eq!(
        b64(&k.hmac_sha512_b64key(&d).await.unwrap()),
        "tYabQaMnw0zwbDC9PbFdH4aiwWrcLjIC76W0UTKSXZ0063q9TastoNtDHaTHBexNG2TRk2/x9bOBbS3Arc1jhA=="
    );
    assert_eq!(kraken_endpoint_path(KEY_CHECK_PATH), KEY_CHECK_PATH);
}

#[test]
fn nonces_grow() {
    let a: i64 = nonce().parse().unwrap();
    let b: i64 = nonce().parse().unwrap();
    assert!(b > a);
}

#[test]
fn read_only_key_accepted_and_trading_key_refused() {
    let ok = kraken_key_check(&fx("key-check-read-only"));
    assert!(ok.read_only, "{:?}", ok.problems);
    assert_eq!(
        (ok.account_kind.as_str(), ok.ip_restricted),
        ("kraken", Some(true))
    );
    let bad = kraken_key_check(&fx("key-check-full-access"));
    assert!(!bad.read_only);
    assert_eq!(
        bad.codes(),
        [ProblemCode::CanTrade, ProblemCode::CanWithdraw],
        "{:?}",
        bad.problems
    );
    assert!(bad.texts()[0].contains("General API \"Read Only\""));
    assert!(bad.texts()[1].contains("set Withdrawal API to \"No Access\""));
    assert!(bad.problems[1]
        .text_in("zh")
        .contains("请把 Withdrawal API 设为“无权限”（No Access）"));
    assert_eq!(bad.ip_restricted, Some(false));
    let none = kraken_key_check(
        &json!({"permissions": {"general": "NO_ACCESS", "transfer": "NO_ACCESS"}}),
    );
    assert!(!none.read_only);
    assert_eq!(none.codes(), [ProblemCode::CannotRead]);
    assert_eq!(none.problems[0].venue, "kraken");
    let odd = kraken_key_check(&json!({"permissions": {"general": "CUSTOM"}}));
    assert_eq!(
        odd.codes(),
        [ProblemCode::GeneralUnknown, ProblemCode::WithdrawalUnknown]
    );
    assert_eq!(odd.problems[0].detail.as_deref(), Some("CUSTOM"));
    let silent = kraken_key_check(&json!({}));
    assert!(
        !silent.read_only,
        "a key whose permissions are not reported is refused"
    );
}

#[test]
fn positions_orders_and_equity_from_the_documented_examples() {
    let marks = kraken_marks(&fx("tickers"));
    assert_eq!(marks.get("PF_XBTUSD"), Some(&30209.9));
    let ps = kraken_positions(&arr(&fx("openpositions"), "openPositions"), &marks, 3);
    assert_eq!(ps.len(), 3);
    let p = &ps[0];
    assert_eq!(
        (p.inst.as_str(), p.base.as_str(), p.dir, p.qty, p.mark),
        ("PF_XBTUSD", "BTC", Dir::Short, 10000.0, 30209.9)
    );
    assert!((p.entry - 9392.749993345933).abs() < 1e-9);
    assert!((p.upl - -607250.006654067).abs() < 1e-6);
    assert!((p.notional - 10000.0 * 30209.9).abs() < 1e-6);
    // No ticker for the fixed-maturity future: the mark falls back to the entry.
    assert_eq!((ps[1].dir, ps[1].base.as_str()), (Dir::Long, "BTC"));
    assert!((ps[1].mark - 9399.749966754434).abs() < 1e-9);
    let orders = kraken_orders(&arr(&fx("openorders"), "openOrders"), 3);
    assert_eq!(orders.len(), 7);
    let o = &orders[0];
    assert_eq!(
        (o.side.as_str(), o.kind.as_str(), o.px, o.qty, o.reduce_only),
        ("sell", "limit", 10640.0, 304.0, true)
    );
    assert_eq!(o.id, "59302619-41d2-4f0b-941f-7e7914760ad3");
    // A buy stop above the mark of a short is its stop; a take-profit is not.
    let stops = kraken_stops(&arr(&fx("openorders-stop"), "openOrders"), &ps, 3);
    assert_eq!(stops.len(), 1);
    assert_eq!(
        (stops[0].dir, stops[0].trigger, stops[0].frac),
        (Dir::Short, 34000.0, 0.5)
    );
    let flex = fx("accounts");
    assert_eq!(
        flex.pointer("/accounts/flex")
            .and_then(|f| opt(f, "portfolioValue")),
        Some(34995.52)
    );
}

#[test]
fn account_log_results_fees_funding_and_closes() {
    let log = arr(&fx("account-log"), "logs");
    // Open: −15 fee; funding −2.5; deposit ignored; close: +500 − 15.25 − 0.5; liquidation: −800 − 4 − 20.
    let total: f64 = log.iter().map(kraken_log_result).sum();
    assert!(
        (total - (-15.0 - 2.5 + 500.0 - 15.25 - 0.5 - 800.0 - 4.0 - 20.0)).abs() < 1e-9,
        "{total}"
    );
    let since = ms_of("2024-03-01T09:00:00Z");
    let c = kraken_close_of(&log, "PF_XBTUSD", since).unwrap();
    assert!((c.pnl - (-15.0 - 2.5 + 500.0 - 15.25 - 0.5)).abs() < 1e-9);
    assert!(!c.liquidated);
    let liq = kraken_close_of(&log, "PF_ETHUSD", since).unwrap();
    assert!(liq.liquidated && (liq.pnl - (-824.0)).abs() < 1e-9);
    // Still open (only the opening trade so far).
    assert_eq!(kraken_close_of(&log[..2], "PF_XBTUSD", since), None);
    let income = kraken_income(&log);
    let kinds: Vec<(IncomeKind, f64, &str)> = income
        .iter()
        .map(|(i, _)| (i.kind, i.amount, i.inst.as_str()))
        .collect();
    assert_eq!(
        kinds,
        vec![
            (IncomeKind::Funding, -2.5, "PF_XBTUSD"),
            (IncomeKind::Funding, -0.5, "PF_XBTUSD"),
            (IncomeKind::LiquidationFee, -20.0, "PF_ETHUSD"),
        ]
    );
    assert!(income[0].1.ends_with(":funding"));
}

#[test]
fn executions_become_fills_and_a_trip_with_real_fees() {
    let ex = arr(&fx("executions"), "elements");
    let fills: Vec<Fill> = ex.iter().filter_map(kraken_fill).collect();
    assert_eq!(fills.len(), 2);
    let (a, b) = (&fills[0], &fills[1]);
    assert_eq!(
        (
            a.inst.as_str(),
            a.side,
            a.qty,
            a.px,
            a.fee,
            a.realized,
            a.maker
        ),
        ("PF_XBTUSD", Side::Buy, 0.5, 60000.0, -15.0, 0.0, true)
    );
    assert_eq!(
        (b.side, b.fee, b.realized, b.maker),
        (Side::Sell, -15.25, 500.0, false)
    );
    assert_eq!(a.trade_id, "fc49fea9-8827-4a2e-8e36-c047523ddc30");
    let income: Vec<Income> = kraken_income(&arr(&fx("account-log"), "logs"))
        .into_iter()
        .map(|(i, _)| i)
        .collect();
    let trips = build_trips(&fills, &income);
    assert_eq!(trips.len(), 1);
    let t = &trips[0];
    assert_eq!(
        (t.base.as_str(), t.dir, t.entry_px, t.exit_px),
        ("BTC", Dir::Long, 60000.0, 61000.0)
    );
    assert_eq!((t.gross, t.fee), (500.0, -30.25));
    assert!(
        (t.funding - (-3.0)).abs() < 1e-9,
        "funding inside the trip: {}",
        t.funding
    );
    assert!((t.net - 466.75).abs() < 1e-9);
}

#[test]
fn error_answers_and_candles() {
    assert_eq!(text(&fx("error"), "error"), "apiLimitExceeded");
    let rows = kraken_candle_rows(&fx("candles"));
    assert_eq!(
        rows,
        vec![[1620816960000.0, 56294.0, 56475.0, 55935.0, 56250.0, 10824.0]]
    );
}

#[test]
fn stream_messages_from_the_documented_examples() {
    let mut book = OrderBook::new();
    assert_eq!(
        text(&fx("ws-challenge"), "message"),
        "226aee50-88fc-4618-a42a-34f7709570b2"
    );
    // The snapshot fills the book quietly.
    assert!(kraken_events(&fx("ws-open-orders-snapshot"), &mut book).is_empty());
    assert_eq!(book.len(), 3);
    let e = kraken_events(&fx("ws-open-orders-new"), &mut book);
    let Event::Order(o) = &e[0] else {
        panic!("{e:?}")
    };
    assert_eq!(
        (
            o.status.as_str(),
            o.side.as_str(),
            o.kind.as_str(),
            o.px,
            o.qty,
            o.reduce_only
        ),
        ("new", "sell", "limit", 10640.0, 304.0, true)
    );
    assert_eq!(o.ts, 1567702877410);
    // A cancel names only the order id: known orders are described, unknown ones re-read the account.
    let mut cancel = fx("ws-open-orders-cancel");
    assert_eq!(kraken_events(&cancel, &mut book), vec![Event::AlgoChanged]);
    cancel["order_id"] = json!("59302619-41d2-4f0b-941f-7e7914760ad3");
    let e = kraken_events(&cancel, &mut book);
    let Event::Order(o) = &e[0] else {
        panic!("{e:?}")
    };
    assert_eq!(
        (o.status.as_str(), o.inst.as_str()),
        ("canceled", "PF_XBTUSD")
    );
    // A stop order from the snapshot being cancelled is a stop change.
    cancel["order_id"] = json!("723ba95f-13b7-418b-8fcf-ab7ba6620555");
    assert_eq!(kraken_events(&cancel, &mut book), vec![Event::AlgoChanged]);
    // Old fills arrive as a snapshot: nothing new happened.
    assert!(kraken_events(&fx("ws-fills-snapshot"), &mut book).is_empty());
    let e = kraken_events(&fx("ws-fills-liquidation"), &mut book);
    let Event::Order(o) = &e[0] else {
        panic!("{e:?}")
    };
    assert!(o.liquidation && o.status == "filled" && o.side == "buy" && o.filled == 2.0);
    assert_eq!(e[1], Event::AccountChanged);
    let sub = kraken_subscribe("fills", "K", "c", "s");
    let v: Value = serde_json::from_str(&sub).unwrap();
    assert_eq!(
        v,
        json!({"event": "subscribe", "feed": "fills", "api_key": "K", "original_challenge": "c", "signed_challenge": "s"})
    );
}
