//! Deribit, against the official API documentation: the documented signature example and the example
//! responses and notifications of the OpenAPI / AsyncAPI specifications (fixtures/deribit/*.json).

use super::*;
use crate::fake;

macro_rules! fixture {
    ($name:literal) => {
        serde_json::from_str::<Value>(include_str!(concat!(
            "../../fixtures/deribit/",
            $name,
            ".json"
        )))
        .expect($name)
    };
}

fn result(v: &Value) -> Value {
    v["result"].clone()
}

#[test]
fn signature_matches_the_documented_example() {
    // "Authentication": ClientSecret=AMANDASECRECT, Timestamp=1576074319000, Nonce=1iqt2wls, Data empty.
    let payload = deribit_auth_payload(1576074319000, "1iqt2wls", "");
    assert_eq!(payload, "1576074319000\n1iqt2wls\n");
    assert_eq!(
        deribit_sign("AMANDASECRECT", &payload),
        "56590594f97921b09b18f166befe0d1319b198bbcdad7ca73382de2f88fe9aa1"
    );
    // The REST form signs METHOD, URI and body too (the documented request, the same timestamp and nonce;
    // the reference value is the docs' own openssl one-liner).
    let rest = deribit_rest_payload(
        1576074319000,
        "1iqt2wls",
        "get",
        "/api/v2/private/get_account_summary?currency=BTC",
        "",
    );
    assert_eq!(
        rest,
        "1576074319000\n1iqt2wls\nGET\n/api/v2/private/get_account_summary?currency=BTC\n\n"
    );
    assert_eq!(
        deribit_sign("AMANDASECRECT", &rest),
        "9bfbc51a2bc372d72cc396cf1a213dc78d42eb74cb7dc272351833ad0de276ab"
    );
    assert_eq!(
        deribit_auth_header("AMANDA", 1576074319000, "1iqt2wls", "ab"),
        "deri-hmac-sha256 id=AMANDA,ts=1576074319000,nonce=1iqt2wls,sig=ab"
    );
    assert_ne!(deribit_nonce(), deribit_nonce());
}

#[tokio::test]
async fn requests_are_signed_and_carry_no_secret() {
    let (c, t) = fake::client();
    t.route(
        "/api/v2/private/get_positions",
        &fixture!("get_positions").to_string(),
    );
    t.route(
        "/api/v2/private/get_open_orders",
        r#"{"jsonrpc":"2.0","id":1,"result":[]}"#,
    );
    let k = fake::keys("AMANDA", "AMANDASECRECT", None);
    let v = c.deribit_view(&k, 4).await.unwrap();
    assert_eq!(v.positions.len(), 1);
    let sent = t.sent.lock().unwrap();
    let r = &sent[0];
    assert_eq!(
        r.url,
        "https://www.deribit.com/api/v2/private/get_positions?currency=any"
    );
    let auth = &r
        .headers
        .iter()
        .find(|(k, _)| k == "Authorization")
        .unwrap()
        .1;
    // id=AMANDA,ts=..,nonce=..,sig=..
    let parts: HashMap<&str, &str> = auth
        .strip_prefix("deri-hmac-sha256 ")
        .unwrap()
        .split(',')
        .filter_map(|p| p.split_once('='))
        .collect();
    assert_eq!(parts["id"], "AMANDA");
    let want = deribit_sign(
        "AMANDASECRECT",
        &deribit_rest_payload(
            parts["ts"].parse().unwrap(),
            parts["nonce"],
            "GET",
            "/api/v2/private/get_positions?currency=any",
            "",
        ),
    );
    assert_eq!(parts["sig"], want);
    assert!(sent
        .iter()
        .all(|r| !r.url.contains("AMANDASECRECT") && r.method == "GET"));
    assert!(sent.iter().all(|r| r.passphrase_header.is_none()));
}

use std::collections::HashMap;

fn unescape(v: &str) -> String {
    let b = v.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                out.push(u8::from_str_radix(&v[i + 1..i + 3], 16).unwrap());
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap()
}

#[test]
fn scope_check() {
    // The documented public/auth answer carries no functional scope: nothing to read with.
    let doc = deribit_key_check(&text(&result(&fixture!("auth")), "scope"));
    assert!(!doc.read_only);
    assert_eq!(
        doc.codes(),
        [ProblemCode::MissingScope, ProblemCode::MissingScope],
        "{:?}",
        doc.problems
    );
    assert_eq!(doc.problems[0].detail.as_deref(), Some("trade:read"));
    assert_eq!(doc.problems[1].detail.as_deref(), Some("account:read"));
    assert_eq!(doc.account_kind, "deribit");
    // Read scopes only: accepted.
    let ok =
        deribit_key_check("connection mainaccount account:read trade:read wallet:read expires:60");
    assert!(ok.read_only, "{:?}", ok.problems);
    assert_eq!(ok.ip_restricted, None);
    // Any write scope: refused, naming it.
    let bad = deribit_key_check("connection account:read trade:read_write wallet:read_write");
    assert!(!bad.read_only);
    assert_eq!(bad.codes(), [ProblemCode::ExtraPermissions]);
    assert_eq!(
        bad.problems[0].detail.as_deref(),
        Some("trade:read_write, wallet:read_write")
    );
    assert!(bad.texts()[0].contains("read scopes only"));
    // trade:none blocks reading positions.
    let none = deribit_key_check("account:read trade:none");
    assert!(!none.read_only);
    assert_eq!(none.codes(), [ProblemCode::MissingScope]);
    assert_eq!(none.problems[0].detail.as_deref(), Some("trade:read"));
    assert_eq!(
        deribit_key_check("account:read trade:read ip:192.0.2.10").ip_restricted,
        Some(true)
    );
    assert_eq!(
        deribit_key_check("account:read trade:read ip:*").ip_restricted,
        Some(false)
    );
}

#[tokio::test]
async fn key_check_asks_for_write_scopes_and_reads_what_is_granted() {
    let (c, t) = fake::client();
    t.route(
        "/api/v2/public/auth",
        r#"{"jsonrpc":"2.0","id":1,"result":{"access_token":"x","scope":"connection mainaccount account:read trade:read wallet:read block_trade:read expires:60","token_type":"bearer"}}"#,
    );
    let k = fake::keys("AMANDA", "AMANDASECRECT", None);
    let r = c.deribit_check(&k).await.unwrap();
    assert!(r.read_only, "{:?}", r.problems);
    let url = t.sent.lock().unwrap()[0].url.clone();
    let q: HashMap<String, String> = url
        .split_once('?')
        .unwrap()
        .1
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.to_string(), unescape(v)))
        .collect();
    assert_eq!(q["grant_type"], "client_signature");
    assert_eq!(q["client_id"], "AMANDA");
    assert_eq!(q["scope"], DERIBIT_PROBE_SCOPE);
    assert!(!url.contains("AMANDASECRECT"));
    let ts: i64 = q["timestamp"].parse().unwrap();
    assert_eq!(
        q["signature"],
        deribit_sign("AMANDASECRECT", &deribit_auth_payload(ts, &q["nonce"], ""))
    );

    // The documented error for a bad signature is an error, not a verdict.
    let (c, t) = fake::client();
    t.route_status(
        "/api/v2/public/auth",
        400,
        r#"{"jsonrpc":"2.0","id":1,"error":{"message":"invalid_credentials","code":13004}}"#,
    );
    let e = c.deribit_check(&k).await.unwrap_err();
    assert!(e.to_string().contains("13004"), "{e}");
}

#[test]
fn instruments() {
    assert!(!deribit_linear("BTC-PERPETUAL") && deribit_linear("BTC_USDC-PERPETUAL"));
    assert!(deribit_is_option("BTC-27MAY20-8750-C") && !deribit_is_option("BTC-26JUN20"));
    assert!(!deribit_is_option("BTC_USDC-PERPETUAL"));
    assert_eq!(deribit_base("ETH_USDC-PERPETUAL"), "ETH");
    assert_eq!(deribit_currency("ETH_USDC-PERPETUAL"), "USDC");
    assert_eq!(deribit_currency("BTC-26JUN20"), "BTC");
    // Inverse sizes are USD, linear and option sizes coins.
    assert_eq!(coin_qty("BTC-PERPETUAL", 100.0, 50_000.0), 0.002);
    assert_eq!(coin_qty("BTC_USDC-PERPETUAL", 0.5, 50_000.0), 0.5);
}

#[test]
fn inverse_futures_and_option_positions() {
    // The documented position: 50 USD of BTC-PERPETUAL, long.
    let raw = result(&fixture!("get_positions"));
    let p = &deribit_positions(raw.as_array().unwrap(), 4)[0];
    assert_eq!(
        (p.inst.as_str(), p.base.as_str(), p.dir),
        ("BTC-PERPETUAL", "BTC", Dir::Long)
    );
    assert_eq!((p.qty, p.entry, p.mark), (0.006687487, 7440.18, 7476.65));
    assert!((p.notional - 0.006687487 * 7476.65).abs() < 1e-9);
    assert_eq!((p.leverage, p.liq_px), (Some(35.639422), None));
    // Inverse P&L is in BTC: converted at the index.
    let mut raw2 = raw.clone();
    raw2[0]["floating_profit_loss"] = json!(0.0001);
    raw2[0]["direction"] = json!("sell");
    raw2[0]["size"] = json!(-50);
    raw2[0]["size_currency"] = json!(-0.006687487);
    let p = &deribit_positions(raw2.as_array().unwrap(), 4)[0];
    assert_eq!((p.dir, p.qty), (Dir::Short, 0.006687487));
    assert!((p.upl - 0.0001 * 7466.79).abs() < 1e-9);
    // A USDC perpetual: sizes and P&L already in coins and USDC.
    let lin = json!([{"instrument_name": "ETH_USDC-PERPETUAL", "kind": "future", "direction": "buy", "size": 2.0,
        "size_currency": 2.0, "average_price": 3000.0, "mark_price": 3100.0, "index_price": 3099.0,
        "floating_profit_loss": 200.0, "leverage": 10, "estimated_liquidation_price": 1500.0}]);
    let p = &deribit_positions(lin.as_array().unwrap(), 4)[0];
    assert_eq!((p.qty, p.upl, p.liq_px), (2.0, 200.0, Some(1500.0)));
    // An option: priced in BTC, shown in USD; no leverage, no liquidation price.
    let opt = json!([{"instrument_name": "BTC-27MAY20-8750-C", "kind": "option", "direction": "sell", "size": -1.0,
        "average_price": 0.028, "average_price_usd": 251.82, "mark_price": 0.03135383, "index_price": 8993.47,
        "floating_profit_loss": -0.00335383, "floating_profit_loss_usd": -30.16}]);
    let p = &deribit_positions(opt.as_array().unwrap(), 4)[0];
    assert_eq!(
        (p.dir, p.qty, p.entry, p.upl),
        (Dir::Short, 1.0, 251.82, -30.16)
    );
    assert!((p.mark - 0.03135383 * 8993.47).abs() < 1e-9);
    assert_eq!((p.notional, p.leverage, p.liq_px), (8993.47, None, None));
    // Closed (zero) positions are dropped.
    assert!(deribit_positions(&[json!({"instrument_name": "BTC-PERPETUAL", "kind": "future", "size": 0, "direction": "zero"})], 4).is_empty());
}

#[test]
fn orders_and_stops() {
    // The documented open order (an option bid of 10 contracts).
    let doc = result(&fixture!("open_orders_by_currency"));
    let o = &deribit_orders(doc.as_array().unwrap(), 4)[0];
    assert_eq!(
        (o.inst.as_str(), o.side.as_str(), o.qty, o.px),
        ("BTC-15FEB19-3250-P", "buy", 10.0, 0.0028)
    );
    // An inverse limit order: 200 USD at 10000 is 0.02 BTC; an untriggered stop is a stop, not an order.
    let pos = deribit_positions(result(&fixture!("get_positions")).as_array().unwrap(), 4);
    let list = vec![
        json!({"instrument_name": "BTC-PERPETUAL", "direction": "sell", "order_type": "limit", "order_state": "open",
            "price": 10000.0, "amount": 200.0, "filled_amount": 0.0, "order_id": "1"}),
        json!({"instrument_name": "BTC-PERPETUAL", "direction": "sell", "order_type": "stop_market", "order_state": "untriggered",
            "trigger_price": 7000.0, "amount": 25.0, "order_id": "2", "reduce_only": true}),
        json!({"instrument_name": "BTC-PERPETUAL", "direction": "sell", "order_type": "take_limit", "order_state": "untriggered",
            "trigger_price": 8000.0, "price": 8000.0, "amount": 50.0, "order_id": "3"}),
    ];
    let orders = deribit_orders(&list, 4);
    assert_eq!(orders.len(), 1);
    assert!((orders[0].qty - 0.02).abs() < 1e-12);
    let stops = deribit_stops(&list, &pos, 4);
    assert_eq!(
        stops.len(),
        1,
        "the take-profit above the long's mark is not a stop"
    );
    assert_eq!((stops[0].trigger, stops[0].dir), (7000.0, Dir::Long));
    // 25 USD of a 50 USD position.
    assert!((stops[0].frac - 25.0 / (0.006687487 * 7476.65)).abs() < 1e-6);
}

#[test]
fn trades_with_fees_and_inverse_pnl() {
    let trades = result(&fixture!("get_user_trades"))["trades"]
        .as_array()
        .unwrap()
        .clone();
    // The documented option trade: 1 BTC call sold at 0.028 BTC, maker fee 0.0004 BTC.
    let f = deribit_fill(&trades[0]).unwrap();
    assert_eq!(
        (f.inst.as_str(), f.side, f.qty, f.maker),
        ("BTC-27MAY20-8750-C", Side::Sell, 1.0, true)
    );
    assert!((f.px - 0.028 * 8993.47).abs() < 1e-9);
    assert!(
        (f.fee - -0.0004 * 8993.47).abs() < 1e-9,
        "fees are costs, in USD"
    );
    // The documented future trade: 10 USD bought at 9681.5 with a maker rebate of 2.1e-7 BTC.
    let f = deribit_fill(&trades[1]).unwrap();
    assert_eq!(
        (f.side, f.px, f.trade_id.as_str()),
        (Side::Buy, 9681.5, "47958936")
    );
    assert!((f.qty - 10.0 / 9681.5).abs() < 1e-15);
    assert!(
        (f.fee - 2.1e-7 * 9679.48).abs() < 1e-12,
        "a rebate is income"
    );
    assert_eq!(f.realized, 0.0);
    // The documented user.changes trade closes 10 USD with a profit of 4.898e-05 BTC.
    let ch = fixture!("ws_changes");
    let t = &ch["params"]["data"]["trades"][0];
    let f = deribit_fill(t).unwrap();
    assert!((f.realized - 4.898e-05 * 17501.88).abs() < 1e-9);
    assert!((f.fee - -1.6e-07 * 17501.88).abs() < 1e-12);
    assert!(!f.maker && !deribit_liquidated(t));
    // A USDC-settled fill: no conversion.
    let lin = json!({"instrument_name": "BTC_USDC-PERPETUAL", "direction": "sell", "amount": 0.1, "price": 60000.0,
        "index_price": 60010.0, "fee": 3.0, "fee_currency": "USDC", "profit_loss": 120.0, "liquidity": "T", "trade_id": "u1", "timestamp": 1});
    let f = deribit_fill(&lin).unwrap();
    assert_eq!((f.qty, f.fee, f.realized), (0.1, -3.0, 120.0));
}

#[test]
fn liquidations() {
    let t = |order_type: &str, liquidation: &str, liquidity: &str| json!({"order_type": order_type, "liquidation": liquidation, "liquidity": liquidity});
    assert!(deribit_liquidated(&t("liquidation", "", "T")));
    assert!(deribit_liquidated(&t("market", "T", "T")));
    assert!(deribit_liquidated(&t("limit", "MT", "M")));
    // The other side of the trade was liquidated, not this account.
    assert!(!deribit_liquidated(&t("limit", "T", "M")));
    assert!(!deribit_liquidated(&t("limit", "", "M")));
}

#[test]
fn transaction_log_funding_and_delivery() {
    let logs = result(&fixture!("get_transaction_log"))["logs"]
        .as_array()
        .unwrap()
        .clone();
    let income: Vec<(Income, String)> = logs.iter().filter_map(deribit_log_income).collect();
    // Perpetual funding in BTC (the settlement and the LSP transfer entries), valued at the USD price.
    assert_eq!(income.len(), 2);
    assert!((income[0].0.amount - 5.12e-06 * 63481.75).abs() < 1e-9);
    assert!((income[1].0.amount - 9.93e-06 * 51807.07).abs() < 1e-9);
    assert_eq!(income[1].1, "deribit-BTC-61311-funding");
    assert!(income
        .iter()
        .all(|(i, _)| i.kind == IncomeKind::Funding && i.inst == "BTC-PERPETUAL"));
    // Option expiries are not deliveries of futures.
    assert!(logs
        .iter()
        .filter_map(deribit_delivery_fill)
        .next()
        .is_none());
    let d = json!({"type": "delivery", "instrument_name": "BTC-26JUN20", "side": "close sell", "amount": 100.0,
        "price": 9000.0, "price_currency": "USD", "index_price": 9010.0, "cashflow": 0.001, "commission": 0.00001,
        "currency": "BTC", "id": 77, "timestamp": 5});
    let f = deribit_delivery_fill(&d).unwrap();
    assert_eq!((f.side, f.trade_id.as_str()), (Side::Sell, "delivery-77"));
    assert!((f.qty - 100.0 / 9000.0).abs() < 1e-12);
    assert!((f.realized - 0.001 * 9010.0).abs() < 1e-9);
    assert!((f.fee - -0.00001 * 9010.0).abs() < 1e-12);
}

#[test]
fn close_result_of_a_position() {
    let trades = vec![
        json!({"instrument_name": "BTC-PERPETUAL", "direction": "buy", "amount": 100.0, "price": 50000.0, "index_price": 50000.0,
            "fee": 0.000001, "fee_currency": "BTC", "profit_loss": 0.0, "trade_id": "1", "timestamp": 1000}),
        json!({"instrument_name": "BTC-PERPETUAL", "direction": "sell", "amount": 100.0, "price": 40000.0, "index_price": 40000.0,
            "fee": 0.000002, "fee_currency": "BTC", "profit_loss": -0.0005, "order_type": "liquidation", "liquidity": "T",
            "trade_id": "2", "timestamp": 2000}),
    ];
    let r = deribit_close_of(&trades, "BTC-PERPETUAL", Dir::Long, 0).unwrap();
    assert!((r.pnl - (-0.000001 * 50000.0 - 0.000002 * 40000.0 - 0.0005 * 40000.0)).abs() < 1e-9);
    assert!(r.liquidated);
    assert!(deribit_close_of(&trades, "BTC-PERPETUAL", Dir::Short, 0).is_none());
    assert!(deribit_close_of(&trades, "ETH-PERPETUAL", Dir::Long, 0).is_none());
}

#[tokio::test]
async fn equity_and_history_from_the_documented_responses() {
    let (c, t) = fake::client();
    t.route(
        "/api/v2/private/get_account_summaries",
        &fixture!("get_account_summaries").to_string(),
    );
    t.route("/api/v2/public/get_index_price", r#"{"jsonrpc":"2.0","id":1,"result":{"index_price":60000.0,"estimated_delivery_price":60000.0}}"#);
    let mut log = fixture!("get_transaction_log");
    log["result"]["continuation"] = Value::Null;
    t.route("/api/v2/private/get_transaction_log", &log.to_string());
    t.route(
        "/api/v2/private/get_user_trades_by_currency_and_time",
        &fixture!("get_user_trades").to_string(),
    );
    let k = fake::keys("AMANDA", "AMANDASECRECT", None);
    let summaries = c.deribit_summaries(&k).await.unwrap();
    let ccys: Vec<String> = summaries.iter().map(|s| text(s, "currency")).collect();
    assert!(ccys.contains(&"BTC".to_string()));
    let eq = c.deribit_equity(&k).await.unwrap();
    let want: f64 = summaries
        .iter()
        .map(|s| {
            num(s, "equity")
                * if stable(&text(s, "currency")) {
                    1.0
                } else {
                    60000.0
                }
        })
        .sum();
    assert!((eq - want).abs() < 1e-6 && eq > 0.0);
    let (fills, income) = c
        .deribit_history(&k, 0, 0, 2_000_000_000_000)
        .await
        .unwrap();
    // Each currency answers the same example here: an option trade (kept out) and a future trade.
    assert_eq!(fills.len(), ccys.len());
    assert!(fills.iter().all(|f| f.inst == "BTC-26JUN20"));
    assert_eq!(income.len(), ccys.len() * 2);
    let urls: Vec<String> = t
        .sent
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.url.clone())
        .collect();
    assert!(urls
        .iter()
        .any(|u| u.contains("get_user_trades_by_currency_and_time")
            && u.contains("kind=future")
            && u.contains("historical=true")));
}

#[test]
fn stream_notifications_from_the_docs() {
    // The documented order notification: a new 200 USD BTC-PERPETUAL bid.
    let e = deribit_events(&fixture!("ws_orders"));
    let Event::Order(o) = &e[0] else {
        panic!("{e:?}")
    };
    assert_eq!(
        (
            o.inst.as_str(),
            o.side.as_str(),
            o.status.as_str(),
            o.kind.as_str()
        ),
        ("BTC-PERPETUAL", "buy", "new", "limit")
    );
    assert!((o.qty - 200.0 / 10542.68).abs() < 1e-12);
    assert_eq!((o.filled, o.liquidation, o.id.as_str()), (0.0, false, "6"));
    // The documented change notification carries a trade and a position: the account changed.
    assert_eq!(
        deribit_events(&fixture!("ws_changes")),
        vec![Event::AccountChanged]
    );
    assert_eq!(
        deribit_events(&fixture!("ws_liquidation")),
        vec![Event::AccountChanged]
    );
    // A stop order waiting for its price changes the stops.
    let stop = json!({"method": "subscription", "params": {"channel": "user.orders.any.any.raw", "data":
        {"instrument_name": "BTC-PERPETUAL", "order_type": "stop_market", "order_state": "untriggered", "trigger_price": 7000, "direction": "sell"}}});
    assert_eq!(deribit_events(&stop), vec![Event::AlgoChanged]);
    // A liquidation order filling.
    let liq = json!({"method": "subscription", "params": {"channel": "user.orders.any.any.raw", "data":
        {"instrument_name": "BTC-PERPETUAL", "order_type": "market", "order_state": "filled", "direction": "sell",
         "amount": 100, "filled_amount": 100, "average_price": 40000, "is_liquidation": true, "order_id": "9"}}});
    let Event::Order(o) = &deribit_events(&liq)[0] else {
        panic!()
    };
    assert!(o.liquidation && o.status == "filled" && (o.filled - 0.0025).abs() < 1e-12);
    // Replies and heartbeats are not events.
    assert!(deribit_events(
        &json!({"jsonrpc": "2.0", "id": 3, "result": ["user.orders.any.any.raw"]})
    )
    .is_empty());
    assert!(deribit_events(
        &json!({"jsonrpc": "2.0", "method": "heartbeat", "params": {"type": "test_request"}})
    )
    .is_empty());
}

#[tokio::test]
async fn stream_logs_in_read_only_keeps_the_heartbeat_and_forwards() {
    let (c, t) = fake::client();
    let order = fixture!("ws_orders").to_string();
    t.ws_script(move |frame| {
        let v: Value = serde_json::from_str(frame).unwrap();
        match v["method"].as_str().unwrap() {
            "public/auth" => vec![json!({"jsonrpc": "2.0", "id": 1, "result": {"access_token": "t", "scope": "connection account:read trade:read"}}).to_string()],
            "private/subscribe" => vec![
                json!({"jsonrpc": "2.0", "id": 3, "result": ["user.orders.any.any.raw"]}).to_string(),
                json!({"jsonrpc": "2.0", "method": "heartbeat", "params": {"type": "test_request"}}).to_string(),
                order.clone(),
            ],
            _ => vec![],
        }
    });
    let k = fake::keys("AMANDA", "AMANDASECRECT", None);
    let (tx, mut rx) = mpsc::channel(8);
    deribit_stream(&c, &k, &tx).await.unwrap();
    assert_eq!(t.ws_urls.lock().unwrap()[0], DERIBIT_WS);
    let sent: Vec<Value> = t
        .ws_sent
        .lock()
        .unwrap()
        .iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let p = &sent[0]["params"];
    assert_eq!(p["grant_type"], "client_signature");
    assert_eq!(p["scope"], DERIBIT_WS_SCOPE);
    assert_eq!(
        p["signature"],
        deribit_sign(
            "AMANDASECRECT",
            &deribit_auth_payload(
                p["timestamp"].as_i64().unwrap(),
                p["nonce"].as_str().unwrap(),
                ""
            )
        )
    );
    assert_eq!(sent[1]["method"], "public/set_heartbeat");
    assert_eq!(sent[2]["method"], "private/subscribe");
    assert_eq!(
        sent[3]["method"], "public/test",
        "the test_request is answered"
    );
    assert!(matches!(rx.try_recv(), Ok(Event::Order(_))));
    assert!(t
        .ws_sent
        .lock()
        .unwrap()
        .iter()
        .all(|s| !s.contains("AMANDASECRECT")));

    // A refused login ends the connection with the exchange's reason.
    let (c, t) = fake::client();
    t.ws_script(|_| {
        vec![
            r#"{"jsonrpc":"2.0","id":1,"error":{"message":"invalid_credentials","code":13004}}"#
                .into(),
        ]
    });
    let e = deribit_stream(&c, &k, &tx).await.unwrap_err();
    assert!(e.to_string().contains("13004"), "{e}");
}

#[tokio::test]
async fn candles_from_the_documented_answer() {
    let doc = result(&fixture!("tradingview_chart_data"));
    let rows = crate::candles::deribit_candle_rows(&doc);
    assert_eq!(
        rows[1],
        [
            1554375600000.0,
            4986.29,
            5250.87,
            4726.6,
            5013.59,
            20.095877981
        ]
    );
    let (c, t) = fake::client();
    t.route(
        "/api/v2/public/get_tradingview_chart_data",
        &fixture!("tradingview_chart_data").to_string(),
    );
    let now = 1_700_000_000_000;
    // An option charts its underlying perpetual.
    let got = c
        .trade_candles(
            "deribit",
            "BTC-27MAY20-8750-C",
            "BTC",
            now - 3_600_000,
            now - 1_800_000,
            now,
        )
        .await
        .unwrap();
    assert_eq!(
        (got.source.as_str(), got.inst.as_str(), got.rows.len()),
        ("deribit", "BTC-PERPETUAL", 2)
    );
    let url = t.sent.lock().unwrap()[0].url.clone();
    assert!(url.contains("instrument_name=BTC-PERPETUAL") && url.contains("resolution="));
}
