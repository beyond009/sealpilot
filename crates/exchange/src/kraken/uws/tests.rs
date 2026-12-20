//! Fixtures in `fixtures/kraken/uws`: `executions-new`, `executions-partial`, `executions-filled` and
//! `subscribe-ack` are the examples printed on docs.kraken.com's Unified WebSocket `executions` page, unchanged;
//! `token` is the `GetWebSocketsToken` response example. `snapshot`, `canceled`, `stop-canceled`,
//! `liquidation`, `subscribe-error`, `permission-denied` and `add-order-validated` are built from the documented
//! schemas and Kraken's error strings (the docs print no example for them).

use super::*;
use crate::{Credentials, LocalKeys};

fn fx(name: &str) -> Value {
    let s = match name {
        "executions-new" => include_str!("../../../fixtures/kraken/uws/executions-new.json"),
        "executions-partial" => {
            include_str!("../../../fixtures/kraken/uws/executions-partial.json")
        }
        "executions-filled" => include_str!("../../../fixtures/kraken/uws/executions-filled.json"),
        "subscribe-ack" => include_str!("../../../fixtures/kraken/uws/subscribe-ack.json"),
        "subscribe-error" => include_str!("../../../fixtures/kraken/uws/subscribe-error.json"),
        "snapshot" => include_str!("../../../fixtures/kraken/uws/snapshot.json"),
        "canceled" => include_str!("../../../fixtures/kraken/uws/canceled.json"),
        "stop-canceled" => include_str!("../../../fixtures/kraken/uws/stop-canceled.json"),
        "liquidation" => include_str!("../../../fixtures/kraken/uws/liquidation.json"),
        "token" => include_str!("../../../fixtures/kraken/uws/token.json"),
        "permission-denied" => include_str!("../../../fixtures/kraken/uws/permission-denied.json"),
        "add-order-validated" => {
            include_str!("../../../fixtures/kraken/uws/add-order-validated.json")
        }
        other => panic!("no fixture {other}"),
    };
    serde_json::from_str(s).unwrap()
}

/// The private key of the docs' Spot REST signing example.
const SPOT_DOC_SECRET: &str =
    "kQH5HW/8p1uGOVjbgWA7FunAmGO8lsSUXNsu3eow76sz84Q18fWxnyRzBHCd3pd5nE9qa99HAZtuZuj6F1huXg==";

fn ws_keys() -> LocalKeys {
    LocalKeys {
        account: 1,
        creds: Credentials {
            key: "WS-PUBLIC".into(),
            secret: SPOT_DOC_SECRET.into(),
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn spot_signature_matches_the_documented_example() {
    let msg = kraken_spot_message(
        "/0/private/AddOrder",
        "1616492376594",
        "nonce=1616492376594&ordertype=limit&pair=XBTUSD&price=37500&type=buy&volume=1.25",
    );
    let sig = b64(&ws_keys().hmac_sha512_b64key(&msg).await.unwrap());
    assert_eq!(
        sig,
        "4/dpxb3iT4tp/ZCVEwSnEsLxx0bqyhLpdfOpc6fn7OR8+UClSV5n9E6aSS8MPtnRfp32bAb0nmbRn6H8ndwLUQ=="
    );
}

#[test]
fn the_derivatives_websocket_ends_on_1_march_2027() {
    assert_eq!(
        chrono::DateTime::from_timestamp_millis(LEGACY_WS_END_MS)
            .unwrap()
            .to_rfc3339(),
        "2027-03-01T00:00:00+00:00"
    );
}

#[test]
fn subscribe_asks_for_derivatives_executions_with_the_token() {
    let v: Value = serde_json::from_str(&kraken_uws_subscribe("TOKEN")).unwrap();
    assert_eq!(v["method"], "subscribe");
    assert_eq!(
        v["params"],
        json!({"channel": "executions", "asset_class": "derivatives", "token": "TOKEN", "snap_orders": true, "snap_trades": false})
    );
}

#[test]
fn order_lifecycle_from_the_documented_examples() {
    let mut book = ExecBook::new();
    // Acks and pongs carry no channel.
    assert!(kraken_uws_events(&fx("subscribe-ack"), &mut book).is_empty());
    let e = kraken_uws_events(&fx("executions-new"), &mut book);
    let Event::Order(o) = &e[0] else {
        panic!("{e:?}")
    };
    assert_eq!(
        (
            o.status.as_str(),
            o.side.as_str(),
            o.kind.as_str(),
            o.inst.as_str(),
            o.px,
            o.qty,
            o.filled
        ),
        ("new", "buy", "limit", "PF_XBTUSD", 50000.0, 0.8, 0.0)
    );
    assert_eq!(o.ts, 1_711_899_999_000);
    assert_eq!(book.len(), 1);
    // A partial fill: the order and an account change.
    let e = kraken_uws_events(&fx("executions-partial"), &mut book);
    let Event::Order(o) = &e[0] else {
        panic!("{e:?}")
    };
    assert_eq!(
        (o.status.as_str(), o.qty, o.filled, o.ts),
        ("partial", 0.8, 0.5, 1_711_900_000_000)
    );
    assert_eq!(e[1], Event::AccountChanged);
    // The final fill closes the order.
    let e = kraken_uws_events(&fx("executions-filled"), &mut book);
    let Event::Order(o) = &e[0] else {
        panic!("{e:?}")
    };
    assert_eq!(
        (o.status.as_str(), o.filled, o.avg),
        ("filled", 0.8, 50000.0)
    );
    assert_eq!(e.last(), Some(&Event::AccountChanged));
    assert!(book.is_empty());
}

#[test]
fn snapshot_fills_the_book_and_cancels_are_described_from_it() {
    let mut book = ExecBook::new();
    assert!(kraken_uws_events(&fx("snapshot"), &mut book).is_empty());
    assert_eq!(book.len(), 2);
    // A cancel carries only the id: the snapshot describes it.
    let e = kraken_uws_events(&fx("canceled"), &mut book);
    let Event::Order(o) = &e[0] else {
        panic!("{e:?}")
    };
    assert_eq!(
        (
            o.status.as_str(),
            o.inst.as_str(),
            o.side.as_str(),
            o.px,
            o.qty,
            o.reduce_only
        ),
        ("canceled", "PF_XBTUSD", "sell", 70000.0, 0.04, true)
    );
    assert_eq!(e.len(), 1, "no fill, no account change: {e:?}");
    // A stop being cancelled is a stop change.
    assert_eq!(
        kraken_uws_events(&fx("stop-canceled"), &mut book),
        vec![Event::AlgoChanged]
    );
    assert!(book.is_empty());
    // An order the connection never saw: the account is read again.
    assert_eq!(
        kraken_uws_events(&fx("canceled"), &mut book),
        vec![Event::AlgoChanged]
    );
}

#[test]
fn a_liquidation_fill_is_a_liquidation() {
    let mut book = ExecBook::new();
    let e = kraken_uws_events(&fx("liquidation"), &mut book);
    let Event::Order(o) = &e[0] else {
        panic!("{e:?}")
    };
    assert!(o.liquidation && o.reduce_only);
    assert_eq!(
        (
            o.kind.as_str(),
            o.status.as_str(),
            o.side.as_str(),
            o.inst.as_str(),
            o.filled,
            o.avg,
            o.ts
        ),
        (
            "liquidation",
            "filled",
            "buy",
            "PF_ETHUSD",
            1.5,
            2317.81,
            1_711_900_920_000
        )
    );
    assert_eq!(e[1], Event::AccountChanged);
}

#[test]
fn ws_key_check_needs_every_permission_probe_refused() {
    let denied = || {
        Err(ExchangeError::Refused(
            "Kraken EGeneral:Permission denied".into(),
        ))
    };
    let ok = kraken_ws_key_check(&Ok("t".into()), &denied(), &denied());
    assert!(ok.read_only && ok.problems.is_empty());
    assert_eq!(ok.account_kind, KIND_UWS);
    // The validate-only order went through: the key can trade.
    let trade = kraken_ws_key_check(
        &Ok("t".into()),
        &Ok(fx("add-order-validated")["result"].clone()),
        &denied(),
    );
    assert_eq!(trade.codes(), vec![ProblemCode::CanTrade]);
    assert_eq!(trade.problems[0].venue, WS_VENUE);
    // Any refusal other than the missing permission counts as the permission being on.
    let odd = kraken_ws_key_check(
        &Ok("t".into()),
        &denied(),
        &Err(ExchangeError::Refused(
            "Kraken EFunding:Unknown asset".into(),
        )),
    );
    assert_eq!(odd.codes(), vec![ProblemCode::CanWithdraw]);
    // No token: WebSocket interface is off.
    let off = kraken_ws_key_check(
        &denied().map(|_: Value| String::new()),
        &denied(),
        &denied(),
    );
    assert_eq!(off.codes(), vec![ProblemCode::CannotRead]);
    assert!(!off.read_only);
}

#[test]
fn documented_answers_parse() {
    assert_eq!(
        text(&fx("token")["result"], "token"),
        "1Dwc4lzSwNWOAwkMdqhssNNFhs1ed606d1WcF3XfEMw"
    );
    assert_eq!(
        fx("permission-denied")["error"][0],
        "EGeneral:Permission denied"
    );
    assert_eq!(fx("subscribe-error")["success"], false);
}
