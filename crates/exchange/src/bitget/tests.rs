//! Bitget, against the official API documentation: the signature examples and the documented example
//! responses (fixtures/bitget/*.json, copied from the docs' "Example Responses" and "Push Data").

use super::*;
use crate::fake;

macro_rules! fixture {
    ($name:literal) => {
        serde_json::from_str::<Value>(include_str!(concat!(
            "../../fixtures/bitget/",
            $name,
            ".json"
        )))
        .expect($name)
    };
}

fn data(v: &Value) -> Value {
    v.get("data").cloned().unwrap_or(Value::Null)
}

/// The secret key the docs use in their WebSocket login example.
const DOC_SECRET: &str = "22582BD0CFF14C41EDBF1AB98506286D";

#[test]
fn prehash_matches_the_documented_examples() {
    // "Get contract depth information": the query string sorted by key.
    let qs = sorted_query(&[("symbol", "BTCUSDT".into()), ("limit", "20".into())]);
    assert_eq!(qs, "limit=20&symbol=BTCUSDT");
    let p = bitget_prehash("16273667805456", "get", "/api/mix/v2/market/depth", &qs, "");
    assert_eq!(
        p,
        "16273667805456GET/api/mix/v2/market/depth?limit=20&symbol=BTCUSDT"
    );
    // "Contract order": no query, the body appended.
    let body = r#"{"productType":"usdt-futures","symbol":"BTCUSDT","size":"8","marginMode":"crossed","side":"buy","orderType":"limit","clientOid":"channel#123456"}"#;
    assert_eq!(
        bitget_prehash(
            "16273667805456",
            "POST",
            "/api/v2/mix/order/place-order",
            "",
            body
        ),
        format!("16273667805456POST/api/v2/mix/order/place-order{body}")
    );
    // The unified-account example.
    assert_eq!(
        bitget_prehash(
            "16273667805456",
            "GET",
            "/api/v3/account/fee-rate",
            "category=SPOT&symbol=BTCUSDT",
            ""
        ),
        "16273667805456GET/api/v3/account/fee-rate?category=SPOT&symbol=BTCUSDT"
    );
    assert_eq!(bitget_ws_prehash("1538054050"), "1538054050GET/user/verify");
}

#[test]
fn signatures_are_base64_hmac_sha256() {
    // Reference values computed independently (Python hmac + base64) over the documented strings.
    assert_eq!(
        bitget_sign(
            DOC_SECRET,
            "16273667805456GET/api/mix/v2/market/depth?limit=20&symbol=BTCUSDT"
        ),
        "30l+qfOwyfwL90Ss/Wz2h2be1+vlW/DKH5rcFIsocEI="
    );
    assert_eq!(
        bitget_sign(
            DOC_SECRET,
            "16273667805456GET/api/v3/account/fee-rate?category=SPOT&symbol=BTCUSDT"
        ),
        "mbezlBha7IouXHZRDNHWelp1jNz1yjB6fIJSR4STTG0="
    );
    assert_eq!(
        bitget_sign(DOC_SECRET, &bitget_ws_prehash("1538054050")),
        "/4S0C3L8mGdm8894ulf8wfnQ6dqMXO8Iw95zlvMN8Zw="
    );
}

#[tokio::test]
async fn requests_carry_key_signature_timestamp_and_passphrase() {
    let (c, t) = fake::client();
    t.route(
        "/api/v2/mix/account/accounts",
        &fixture!("classic_accounts").to_string(),
    );
    let k = fake::keys("bg_key", DOC_SECRET, Some("pass"));
    let eq = c.bitget_equity(&k, BitgetAccount::Classic).await.unwrap();
    assert!((eq - 10582.902657719473).abs() < 1e-9);
    let sent = t.sent.lock().unwrap();
    let r = &sent[0];
    let h = |n: &str| {
        r.headers
            .iter()
            .find(|(k, _)| k == n)
            .map(|(_, v)| v.clone())
    };
    assert_eq!(h("ACCESS-KEY").as_deref(), Some("bg_key"));
    assert_eq!(r.passphrase_header, Some("ACCESS-PASSPHRASE"));
    let ts = h("ACCESS-TIMESTAMP").unwrap();
    let want = bitget_sign(
        DOC_SECRET,
        &format!("{ts}GET/api/v2/mix/account/accounts?productType=USDT-FUTURES"),
    );
    assert_eq!(h("ACCESS-SIGN"), Some(want));
    assert!(!r.url.contains(DOC_SECRET));
}

#[test]
fn classic_key_permissions() {
    // The documented example: futures holdings and orders, read-only, bound to an IP.
    let ok = bitget_classic_key_check(&data(&fixture!("classic_spot_account_info")));
    assert!(ok.read_only, "{:?}", ok.problems);
    assert_eq!(ok.account_kind, "bitget");
    assert_eq!(ok.ip_restricted, Some(true));
    // Futures order writing and withdrawals are refused.
    let bad =
        bitget_classic_key_check(&json!({"authorities": ["cpor", "coow", "wwow"], "ips": ""}));
    assert!(!bad.read_only);
    assert_eq!(bad.codes(), [ProblemCode::ExtraPermissions]);
    assert_eq!(bad.problems[0].venue, "bitget");
    assert_eq!(bad.problems[0].detail.as_deref(), Some("coow, wwow"));
    assert!(bad.texts()[0].contains("\"Read-only\""));
    assert_eq!(bad.ip_restricted, Some(false));
    // An unknown permission is not taken for a read-only one.
    assert!(!bitget_classic_key_check(&json!({"authorities": ["cpor", "zzzz"]})).read_only);
    // Spot-only read keys cannot read futures.
    let spot = bitget_classic_key_check(&json!({"authorities": ["stor"]}));
    assert!(!spot.read_only);
    assert_eq!(spot.codes(), [ProblemCode::CannotReadFutures]);
    assert!(spot.problems[0]
        .text_in("zh")
        .contains("“合约”（Futures）只读权限"));
}

#[test]
fn unified_key_permissions() {
    // The documented example is a read-and-write key that can withdraw: refused for both.
    let bad = bitget_uta_key_check(&data(&fixture!("uta_account_info")));
    assert!(!bad.read_only);
    assert_eq!(
        bad.codes(),
        [ProblemCode::NotReadOnly, ProblemCode::CanWithdraw],
        "{:?}",
        bad.problems
    );
    assert!(bad.texts()[1].contains("turn withdrawals off"));
    assert_eq!(bad.account_kind, "bitget_uta");
    assert_eq!(bad.ip_restricted, Some(true));
    let ok = bitget_uta_key_check(
        &json!({"permType": "read-only", "permissions": ["uta_mgt", "uta_trade"], "ips": ""}),
    );
    assert!(ok.read_only && ok.ip_restricted == Some(false));
}

#[tokio::test]
async fn key_check_finds_the_account_type() {
    // A unified account answers the v3 settings ("hybrid" in the documented example).
    let (c, t) = fake::client();
    t.route(
        "/api/v3/account/settings",
        &fixture!("uta_settings").to_string(),
    );
    t.route(
        "/api/v3/account/info",
        &json!({"code": "00000", "data": {"permType": "read-only", "permissions": ["uta_mgt"], "ips": "1.2.3.4"}}).to_string(),
    );
    let k = fake::keys("k", "s", Some("p"));
    let r = c.bitget_check(&k).await.unwrap();
    assert!(r.read_only && r.account_kind == "bitget_uta");
    // A classic account is refused there and answers the v2 account info.
    let (c, t) = fake::client();
    t.route_status(
        "/api/v3/account/settings",
        400,
        r#"{"code":"40084","msg":"You are in Classic Account mode"}"#,
    );
    t.route(
        "/api/v2/spot/account/info",
        &fixture!("classic_spot_account_info").to_string(),
    );
    let r = c.bitget_check(&k).await.unwrap();
    assert!(r.read_only && r.account_kind == "bitget");
    assert_eq!(
        t.paths(),
        ["/api/v3/account/settings", "/api/v2/spot/account/info"]
    );
    // A key the exchange rejects is an error, not a verdict.
    let (c, t) = fake::client();
    t.route_status(
        "/api/",
        400,
        r#"{"code":"40006","msg":"Invalid ACCESS_KEY"}"#,
    );
    let e = c.bitget_check(&k).await.unwrap_err();
    assert!(
        matches!(e, ExchangeError::Refused(ref m) if m.contains("40006")),
        "{e}"
    );
}

#[test]
fn hedge_and_one_way_sides() {
    use PosSide::*;
    let cases = [
        // (side, tradeSide, posMode) -> (trade direction, position side)
        (("buy", "open", "hedge_mode"), (Side::Buy, Long)),
        (("sell", "open", "hedge_mode"), (Side::Sell, Short)),
        // Hedge mode: closing a long is side=buy, tradeSide=close (the docs' table); the trade sells.
        (("buy", "close", "hedge_mode"), (Side::Sell, Long)),
        (("sell", "close", "hedge_mode"), (Side::Buy, Short)),
        (
            ("sell", "burst_close_long", "hedge_mode"),
            (Side::Sell, Long),
        ),
        (
            ("buy", "dte_sys_adl_close_short", "hedge_mode"),
            (Side::Buy, Short),
        ),
        (("sell", "sell_single", "one_way_mode"), (Side::Sell, Both)),
        (
            ("buy", "burst_buy_single", "one_way_mode"),
            (Side::Buy, Both),
        ),
    ];
    for ((s, ts, pm), want) in cases {
        assert_eq!(bitget_classic_sides(s, ts, pm), want, "{s} {ts} {pm}");
    }
}

#[test]
fn classic_positions_stops_and_orders() {
    let raw = data(&fixture!("classic_all_position"));
    let raw = raw.as_array().unwrap().clone();
    let ps = bitget_positions(&raw, 3);
    let p = &ps[0];
    assert_eq!(
        (p.inst.as_str(), p.base.as_str(), p.dir),
        ("BTCUSDT", "BTC", Dir::Short)
    );
    assert_eq!(
        (p.qty, p.entry, p.mark),
        (0.0155, 88_505.233_333_333_34, 93203.4)
    );
    assert!((p.upl - -72.821_583_333_333_34).abs() < 1e-9);
    assert!((p.notional - 0.0155 * 93203.4).abs() < 1e-9);
    assert_eq!(p.leverage, Some(14.0));
    assert_eq!(p.opened_ms, Some(1766103799183));
    assert!(p.liq_px.unwrap() > 5_000_000.0);

    // The documented trigger order opens a long: not a stop. A stop-loss above the short is; one below is not.
    let mut plans = data(&fixture!("classic_orders_plan_pending"))["entrustedList"]
        .as_array()
        .unwrap()
        .clone();
    plans.push(json!({"planType": "loss_plan", "symbol": "BTCUSDT", "size": "0.0155", "triggerPrice": "95000",
        "side": "sell", "posSide": "short", "tradeSide": "close", "posMode": "hedge_mode"}));
    plans.push(
        json!({"planType": "pos_loss", "symbol": "BTCUSDT", "size": "", "triggerPrice": "90000",
        "side": "sell", "posSide": "short", "tradeSide": "close"}),
    );
    let mut raw2 = raw.clone();
    raw2[0]["stopLoss"] = json!("96000");
    let ps2 = bitget_positions(&raw2, 3);
    let stops = bitget_classic_stops(&plans, &ps2, &raw2, 3);
    let triggers: Vec<f64> = stops.iter().map(|s| s.trigger).collect();
    assert_eq!(triggers, [96000.0, 95000.0]);
    assert!(stops.iter().all(|s| s.frac == 1.0 && s.dir == Dir::Short));

    let orders = data(&fixture!("classic_orders_pending"))["entrustedList"]
        .as_array()
        .unwrap()
        .clone();
    let o = &bitget_classic_orders(&orders, 3)[0];
    assert_eq!(
        (o.inst.as_str(), o.side.as_str(), o.dir),
        ("ETHUSDT", "buy", Some(Dir::Long))
    );
    assert!(
        (o.qty - 87.9).abs() < 1e-9,
        "unfilled part of the documented order"
    );
    assert!(!o.reduce_only);
}

#[test]
fn unified_positions_stops_and_orders() {
    let raw = data(&fixture!("uta_current_position"))["list"]
        .as_array()
        .unwrap()
        .clone();
    let ps = bitget_positions(&raw, 5);
    let p = &ps[0];
    assert_eq!(
        (p.inst.as_str(), p.dir, p.qty, p.entry, p.mark),
        ("BTCUSDT", Dir::Long, 119.2068, 108674.0, 118097.0)
    );
    assert_eq!(
        (p.leverage, p.liq_px, p.opened_ms),
        (Some(3.0), Some(43099.9), Some(1736378720620))
    );
    // The documented TP/SL order: stop-loss at 90000 below the long's mark, closing 0.01 of 119.2 BTC.
    let tpsl = data(&fixture!("uta_unfilled_strategy_orders"))
        .as_array()
        .unwrap()
        .clone();
    let s = bitget_uta_stops(&tpsl, &ps, 5);
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].trigger, 90000.0);
    assert!((s[0].frac - 0.01 / 119.2068).abs() < 1e-12);
    let open = data(&fixture!("uta_unfilled_orders"))["list"]
        .as_array()
        .unwrap()
        .clone();
    let o = &bitget_uta_orders(&open, 5)[0];
    assert_eq!(
        (o.side.as_str(), o.dir, o.px, o.qty, o.reduce_only),
        ("buy", Some(Dir::Long), 45000.0, 0.01, false)
    );
}

#[test]
fn closed_positions_fees_and_funding() {
    // Classic: netProfit = pnl + totalFunding + openFee + closeFee (the docs' formula); the example's net is kept.
    let r = &data(&fixture!("classic_history_position"))["list"][0];
    let t = bitget_trip(r);
    assert_eq!(
        (t.inst.as_str(), t.dir, t.entry_px, t.exit_px),
        ("BTCUSDT", Dir::Long, 32000.0, 32500.0)
    );
    assert_eq!(
        (t.max_qty, t.gross, t.funding, t.net),
        (0.01, 14.1, 0.1, 12.1)
    );
    assert!((t.fee - -0.02).abs() < 1e-12, "fees are costs");
    assert_eq!(t.notional, 320.0);
    assert_eq!(t.key, "bitget:xxxxxxxxxxx");
    // Unified: fees reported negative.
    let r = &data(&fixture!("uta_history_position"))["list"][0];
    let t = bitget_trip(r);
    assert_eq!(
        (t.inst.as_str(), t.dir, t.max_qty),
        ("EOSUSDT", Dir::Long, 58.0)
    );
    assert!((t.fee - -45.472).abs() < 1e-9);
    assert_eq!((t.gross, t.net), (-0.116, -45.588));
    assert_eq!((t.opened_ms, t.closed_ms), (1729928018076, 1729929656321));
}

#[test]
fn fills_with_real_fees() {
    let r = &data(&fixture!("classic_fill_history"))["fillList"][0];
    let f = bitget_classic_fill(r);
    assert_eq!(
        (f.inst.as_str(), f.side, f.pos_side),
        ("ETHUSDT", Side::Sell, PosSide::Both)
    );
    assert_eq!(
        (f.px, f.qty, f.realized, f.maker),
        (1801.33, 0.02, 0.0252, false)
    );
    assert_eq!(f.fee, -0.02161596, "classic fees are negative for a cost");
    assert_eq!(f.ts, 1698730804882);
    let r = &data(&fixture!("uta_fills"))["list"][0];
    let f = bitget_uta_fill(r);
    assert_eq!(
        (f.side, f.pos_side, f.qty, f.px),
        (Side::Sell, PosSide::Short, 0.01, 106950.1)
    );
    assert_eq!(f.fee, -0.6417006, "the unified fee is the amount charged");
    assert_eq!(f.realized, -0.002);
    assert_eq!(f.trade_id, "131111111111111111");
}

#[test]
fn funding_rows_and_bills() {
    let doc = &data(&fixture!("uta_financial_records"))["list"][0];
    assert!(
        bitget_uta_income(doc).is_none(),
        "an order fill is not income"
    );
    let (i, id) = bitget_uta_income(
        &json!({"id": "9", "symbol": "btcusdt", "type": "CONTRACT_MAIN_SETTLE_FEE_USER_OUT",
        "amount": "-1.25", "ts": "1745853486185"}),
    )
    .unwrap();
    assert_eq!(
        (i.kind, i.inst.as_str(), i.amount, i.ts, id.as_str()),
        (
            IncomeKind::Funding,
            "BTCUSDT",
            -1.25,
            1745853486185,
            "bitget-9"
        )
    );
    let (i, _) = bitget_uta_income(
        &json!({"id": "10", "symbol": "BTCUSDT", "type": "LIQ_FEE", "amount": "-3"}),
    )
    .unwrap();
    assert_eq!(i.kind, IncomeKind::LiquidationFee);
    // Classic bills: the funding fee and the opening fee of the documented example.
    let bills = data(&fixture!("classic_bill"))["bills"]
        .as_array()
        .unwrap()
        .clone();
    let sum: f64 = bills
        .iter()
        .filter(|b| bitget_bill_counts(b))
        .map(|b| num(b, "amount") + num(b, "fee"))
        .sum();
    assert!((sum - (-0.004992 - 0.222012)).abs() < 1e-12);
    assert!(!bitget_bill_counts(
        &json!({"businessType": "trans_from_exchange"})
    ));
}

#[test]
fn liquidations_mark_their_trip() {
    let mut trips = vec![bitget_trip(
        &json!({"positionId": "1", "symbol": "BTCUSDT", "holdSide": "long",
        "openAvgPrice": "30000", "closeAvgPrice": "27000", "openTotalPos": "1", "pnl": "-3000", "netProfit": "-3010",
        "ctime": "1000", "utime": "5000"}),
    )];
    let fills = vec![
        json!({"symbol": "BTCUSDT", "side": "sell", "tradeSide": "burst_close_long", "posMode": "hedge_mode", "cTime": "5000"}),
    ];
    bitget_mark_liquidations(&mut trips, &fills);
    assert!(trips[0].liquidated);
    let r = bitget_close_of(
        &[
            json!({"positionId": "1", "symbol": "BTCUSDT", "holdSide": "long", "netProfit": "-3010", "ctime": "1000", "utime": "5000"}),
        ],
        &fills,
        Dir::Long,
        0,
    );
    assert_eq!(
        r,
        Some(CloseResult {
            pnl: -3010.0,
            liquidated: true
        })
    );
    assert_eq!(bitget_close_of(&[], &fills, Dir::Long, 0), None);
}

#[tokio::test]
async fn whole_views_from_the_documented_responses() {
    let (c, t) = fake::client();
    t.route(
        "/api/v2/mix/position/all-position",
        &fixture!("classic_all_position").to_string(),
    );
    t.route(
        "/api/v2/mix/order/orders-plan-pending",
        &fixture!("classic_orders_plan_pending").to_string(),
    );
    t.route(
        "/api/v2/mix/order/orders-pending",
        &fixture!("classic_orders_pending").to_string(),
    );
    let k = fake::keys("k", "s", Some("p"));
    let v = c.bitget_view(&k, BitgetAccount::Classic, 9).await.unwrap();
    assert_eq!(
        (v.positions.len(), v.orders.len(), v.stops.len()),
        (1, 1, 0)
    );
    assert_eq!(v.positions[0].account, 9);

    let (c, t) = fake::client();
    t.route(
        "/api/v3/position/current-position",
        &fixture!("uta_current_position").to_string(),
    );
    t.route(
        "/api/v3/trade/unfilled-strategy-orders",
        &fixture!("uta_unfilled_strategy_orders").to_string(),
    );
    t.route(
        "/api/v3/trade/unfilled-orders",
        &fixture!("uta_unfilled_orders").to_string(),
    );
    t.route(
        "/api/v3/account/assets",
        &fixture!("uta_assets").to_string(),
    );
    let v = c.bitget_view(&k, BitgetAccount::Unified, 9).await.unwrap();
    assert_eq!(
        (v.positions.len(), v.orders.len(), v.stops.len()),
        (1, 1, 1)
    );
    let eq = c.bitget_equity(&k, BitgetAccount::Unified).await.unwrap();
    assert_eq!(eq, 11.13919278);
    // Only GET requests are ever made.
    assert!(t.sent.lock().unwrap().iter().all(|r| r.method == "GET"));
}

#[tokio::test]
async fn history_pages_follow_the_cursor() {
    let (c, t) = fake::client();
    // One page shorter than the limit: one request per weekly window.
    t.route(
        "/api/v2/mix/order/fill-history",
        &fixture!("classic_fill_history").to_string(),
    );
    let k = fake::keys("k", "s", Some("p"));
    let rows = c.bitget_classic_fills(&k, 0, 3 * WEEK).await.unwrap();
    assert_eq!(rows.len(), 3, "one fill per window");
    let urls: Vec<String> = t
        .sent
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.url.clone())
        .collect();
    assert_eq!(urls.len(), 3);
    assert!(
        urls[0].contains(&format!("startTime={}", 2 * WEEK))
            && urls[0].contains(&format!("endTime={}", 3 * WEEK))
    );
    assert!(urls.iter().all(|u| u.contains("productType=USDT-FUTURES")));
}

#[test]
fn stream_pushes_from_the_docs() {
    // Classic order push: a hedge-mode long opening, live.
    let e = bitget_events(&fixture!("ws_classic_orders"));
    let Event::Order(o) = &e[0] else {
        panic!("{e:?}")
    };
    assert_eq!(
        (o.inst.as_str(), o.side.as_str(), o.status.as_str()),
        ("ETHUSDT", "buy", "new")
    );
    assert_eq!(
        (o.px, o.qty, o.filled, o.reduce_only, o.liquidation),
        (3000.0, 0.4, 0.0, false, false)
    );
    assert_eq!(o.id, "13333333333333333333");
    assert_eq!(
        bitget_events(&fixture!("ws_classic_orders_algo")),
        vec![Event::AlgoChanged]
    );
    let cp = bitget_events(&fixture!("ws_classic_positions"));
    let Event::Position(cp0) = &cp[0] else {
        panic!("{cp:?}")
    };
    assert_eq!(
        (
            cp0.inst.as_str(),
            cp0.dir,
            cp0.one_way,
            cp0.qty,
            cp0.entry,
            cp0.mark
        ),
        ("ETHUSDT", Some(Dir::Short), false, 0.1, 1900.0, 2500.0)
    );
    // Unified order push: a filled market buy.
    let e = bitget_events(&fixture!("ws_uta_order"));
    let Event::Order(o) = &e[0] else {
        panic!("{e:?}")
    };
    assert_eq!(
        (
            o.inst.as_str(),
            o.side.as_str(),
            o.status.as_str(),
            o.filled,
            o.avg
        ),
        ("BTCUSDT", "buy", "filled", 0.001, 83131.5)
    );
    let up = bitget_events(&fixture!("ws_uta_position"));
    let Event::Position(up0) = &up[0] else {
        panic!("{up:?}")
    };
    assert_eq!(
        (up0.inst.as_str(), up0.dir, up0.one_way, up0.qty, up0.mark),
        ("BTCUSDT", Some(Dir::Long), false, 0.0, 94987.1)
    );
    // A liquidation fill closing a long.
    let liq = json!({"arg": {"instType": "USDT-FUTURES", "channel": "orders"}, "data": [{"instId": "BTCUSDT", "side": "sell",
        "tradeSide": "burst_close_long", "posMode": "hedge_mode", "status": "filled", "size": "1", "accBaseVolume": "1", "orderId": "7"}]});
    let Event::Order(o) = &bitget_events(&liq)[0] else {
        panic!()
    };
    assert!(o.liquidation && o.side == "sell" && o.status == "filled");
    // Subscription acknowledgements and other products are ignored.
    assert!(bitget_events(&json!({"event": "subscribe", "arg": {"channel": "orders"}})).is_empty());
    assert!(bitget_events(&json!({"arg": {"instType": "UTA", "topic": "order"}, "data": [{"category": "spot", "symbol": "BTCUSDT"}]})).is_empty());
}

#[tokio::test]
async fn stream_logs_in_subscribes_and_forwards() {
    let (c, t) = fake::client();
    let push = fixture!("ws_classic_orders").to_string();
    t.ws_script(move |frame| {
        if frame.contains("\"login\"") {
            vec![r#"{"event":"login","code":"0","msg":""}"#.into()]
        } else if frame.contains("subscribe") {
            vec![r#"{"event":"subscribe","arg":{"instType":"USDT-FUTURES","channel":"orders","instId":"default"}}"#.into(), push.clone()]
        } else {
            vec![]
        }
    });
    let k = fake::keys("bg_key", DOC_SECRET, Some("pa\"ss"));
    let (tx, mut rx) = mpsc::channel(8);
    bitget_stream(&c, BitgetAccount::Classic, &k, &tx)
        .await
        .unwrap();
    assert_eq!(t.ws_urls.lock().unwrap()[0], BITGET_WS_CLASSIC);
    let sent = t.ws_sent.lock().unwrap().clone();
    let login: Value = serde_json::from_str(&sent[0]).unwrap();
    let a = &login["args"][0];
    assert_eq!(a["apiKey"], "bg_key");
    assert_eq!(a["passphrase"], "pa\"ss");
    let ts = a["timestamp"].as_str().unwrap();
    assert_eq!(a["sign"], bitget_sign(DOC_SECRET, &bitget_ws_prehash(ts)));
    let sub: Value = serde_json::from_str(&sent[1]).unwrap();
    let channels: Vec<&str> = sub["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["channel"].as_str().unwrap())
        .collect();
    assert_eq!(channels, ["orders", "orders-algo", "positions"]);
    assert!(matches!(rx.try_recv(), Ok(Event::Order(_))));

    // A refused login ends the connection with the exchange's reason.
    let (c, t) = fake::client();
    t.ws_script(|_| vec![r#"{"event":"error","code":"30005","msg":"Invalid sign"}"#.into()]);
    let e = bitget_stream(&c, BitgetAccount::Unified, &k, &tx)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("30005"), "{e}");
    assert_eq!(t.ws_urls.lock().unwrap()[0], BITGET_WS_UTA);
}

#[tokio::test]
async fn candles_from_the_documented_answer() {
    let rows = crate::candles::bitget_candle_rows(&fixture!("classic_history_candles"));
    assert_eq!(
        rows[0],
        [
            1687708800000.0,
            27176.93,
            27177.43,
            27166.93,
            27177.43,
            2990.08
        ]
    );
    let (c, t) = fake::client();
    t.route(
        "/api/v2/mix/market/history-candles",
        &fixture!("classic_history_candles").to_string(),
    );
    let now = 1_700_000_000_000;
    let got = c
        .trade_candles(
            "bitget",
            "BTCUSDT",
            "BTC",
            now - 3_600_000,
            now - 1_800_000,
            now,
        )
        .await
        .unwrap();
    assert_eq!(
        (got.source.as_str(), got.inst.as_str(), got.rows.len()),
        ("bitget", "BTCUSDT", 2)
    );
    let sent = t.sent.lock().unwrap();
    assert!(sent[0].url.starts_with("https://api.bitget.com/api/v2/mix/market/history-candles?symbol=BTCUSDT&productType=USDT-FUTURES&granularity="));
    assert!(
        sent.iter().all(|r| r.headers.is_empty()),
        "market data is public: no key"
    );
}
