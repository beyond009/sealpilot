//! `import.csv` and `export.reports` inside the app, on real temp databases: an export imported into a fresh
//! database gives the same statistics; an imported account is a manual one (no key check, no sync); undo
//! deletes exactly the imported rows.

use super::*;

async fn login(app: &Router) -> String {
    let (_, _, cookie) = call(
        app,
        "POST",
        "/api/setup",
        json!({"setup_token": "tok", "password": "long enough pw"}),
        None,
    )
    .await;
    cookie.unwrap()
}

async fn raw(
    app: &Router,
    method: &str,
    uri: &str,
    body: Vec<u8>,
    cookie: &str,
) -> (StatusCode, Vec<u8>) {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("cookie", cookie)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let st = res.status();
    (
        st,
        axum::body::to_bytes(res.into_body(), 64 << 20)
            .await
            .unwrap()
            .to_vec(),
    )
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

async fn import(app: &Router, cookie: &str, name: &str, opts: Value, body: Vec<u8>) -> Value {
    let uri = format!(
        "/api/p/import.csv/import?name={}&opts={}",
        enc(name),
        enc(&opts.to_string())
    );
    let (st, b) = raw(app, "POST", &uri, body, cookie).await;
    let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
    assert_eq!(st, StatusCode::OK, "{v}");
    v
}

/// Dashboard figures without account ids (the fresh database numbers its accounts its own way).
async fn stats(app: &Router, cookie: &str, tz: i32) -> Value {
    let (st, mut v, _) = call(
        app,
        "GET",
        &format!("/api/dashboard?tz={tz}"),
        json!({}),
        Some(cookie),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    fn strip(v: &mut Value) {
        match v {
            Value::Object(m) => {
                m.remove("account_id");
                m.values_mut().for_each(strip);
            }
            Value::Array(a) => a.iter_mut().for_each(strip),
            _ => {}
        }
    }
    strip(&mut v);
    v
}

/// A made-up Binance USDⓈ-M history: one-way BTC trades with partial fills, a flip through zero, hedge-mode ETH,
/// fees, maker and taker fills, funding inside and outside the trades and a liquidation fee.
async fn seed(state: &AppState) {
    sqlx::query("INSERT INTO accounts (id, exchange, label, account_kind, secret, created_at) VALUES (1, 'binance', 'MY-PRIVATE-LABEL', 'binance_um', '', 0)")
        .execute(&state.db)
        .await
        .unwrap();
    let t0: i64 = 1_735_689_600_000; // 2025-01-01
    let h = 3_600_000i64;
    let mut id = 1000;
    let mut fill = |inst: &str,
                    ts: i64,
                    side: &str,
                    pos: &str,
                    px: f64,
                    qty: f64,
                    realized: f64,
                    maker: bool| {
        id += 1;
        (
            inst.to_string(),
            id.to_string(),
            ts,
            side.to_string(),
            pos.to_string(),
            px,
            qty,
            -px * qty * 0.0004,
            realized,
            maker,
        )
    };
    let mut rows = Vec::new();
    for k in 0..30i64 {
        let ts = t0 + k * 13 * h;
        let px = 90_000.0 + (k % 7) as f64 * 350.0;
        let exit = px * if k % 3 == 0 { 0.985 } else { 1.012 };
        // Opened in two fills, closed in one.
        rows.push(fill(
            "BTCUSDT",
            ts,
            "buy",
            "both",
            px,
            0.01,
            0.0,
            k % 2 == 0,
        ));
        rows.push(fill(
            "BTCUSDT",
            ts + 600_000,
            "buy",
            "both",
            px + 20.0,
            0.01,
            0.0,
            false,
        ));
        rows.push(fill(
            "BTCUSDT",
            ts + 4 * h,
            "sell",
            "both",
            exit,
            0.02,
            (exit - px - 10.0) * 0.02,
            true,
        ));
    }
    // A flip: long 0.03 sold 0.05 (closes, then opens a 0.02 short), bought back.
    let ts = t0 + 400 * h;
    rows.push(fill(
        "BTCUSDT", ts, "buy", "both", 95_000.0, 0.03, 0.0, false,
    ));
    rows.push(fill(
        "BTCUSDT",
        ts + h,
        "sell",
        "both",
        96_000.0,
        0.05,
        30.0,
        false,
    ));
    rows.push(fill(
        "BTCUSDT",
        ts + 2 * h,
        "buy",
        "both",
        95_500.0,
        0.02,
        10.0,
        true,
    ));
    // Hedge mode ETH, long and short at once.
    for k in 0..10i64 {
        let ts = t0 + 420 * h + k * 30 * h;
        rows.push(fill("ETHUSDT", ts, "buy", "long", 3000.0, 1.0, 0.0, false));
        rows.push(fill(
            "ETHUSDT",
            ts + h,
            "sell",
            "short",
            3010.0,
            0.5,
            0.0,
            true,
        ));
        rows.push(fill(
            "ETHUSDT",
            ts + 5 * h,
            "buy",
            "short",
            2990.0 + k as f64,
            0.5,
            (3010.0 - 2990.0 - k as f64) * 0.5,
            false,
        ));
        rows.push(fill(
            "ETHUSDT",
            ts + 6 * h,
            "sell",
            "long",
            2980.0 + 4.0 * k as f64,
            1.0,
            -20.0 + 4.0 * k as f64,
            false,
        ));
    }
    for (inst, tid, ts, side, pos, px, qty, fee, realized, maker) in rows {
        sqlx::query("INSERT INTO fills (account_id, inst, trade_id, ts, side, pos_side, px, qty, fee, realized, maker, order_id) VALUES (1, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(inst).bind(&tid).bind(ts).bind(side).bind(pos).bind(px).bind(qty).bind(fee).bind(realized).bind(maker).bind(format!("o{tid}"))
            .execute(&state.db).await.unwrap();
    }
    let income = [
        (t0 + 2 * h, "funding", "BTCUSDT", -0.42, "i1"),
        (t0 + 13 * h + 3 * h, "funding", "BTCUSDT", 0.13, "i2"),
        (t0 + 420 * h + 3 * h, "funding", "ETHUSDT", -0.9, "i3"),
        (t0 + 300 * h, "funding", "BTCUSDT", -0.05, "i4"),
        (
            t0 + 420 * h + 6 * h + 1000,
            "liquidation_fee",
            "ETHUSDT",
            -1.5,
            "i5",
        ),
    ];
    for (ts, kind, inst, amount, tx) in income {
        sqlx::query("INSERT INTO income (account_id, ts, ts_sec, kind, inst, amount, tx_id) VALUES (1, ?, ?, ?, ?, ?, ?)")
            .bind(ts).bind(ts / 1000).bind(kind).bind(inst).bind(amount).bind(tx)
            .execute(&state.db).await.unwrap();
    }
    // Trades rebuilt the way the history sync does it.
    state
        .kernel
        .service::<dyn sealpilot_kernel::exchange::HistorySync>()
        .unwrap()
        .import(1, Default::default())
        .await
        .unwrap();
}

#[tokio::test]
async fn export_then_import_into_a_fresh_database_gives_the_same_stats() {
    let (app, state, _d) = app().await;
    let cookie = login(&app).await;
    seed(&state).await;
    let before = stats(&app, &cookie, 480).await;
    assert!(
        before["summary"]["n"].as_u64().unwrap() >= 40,
        "{}",
        before["summary"]
    );
    let (st, csv) = raw(
        &app,
        "GET",
        "/api/p/export.reports/fills.csv",
        vec![],
        &cookie,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, xlsx) = raw(
        &app,
        "GET",
        "/api/p/export.reports/fills.xlsx",
        vec![],
        &cookie,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // The label stays on this server's files but is never needed to import them.
    // Importing the export back into the same account adds nothing.
    let v = import(
        &app,
        &cookie,
        "fills.csv",
        json!({"account": 1}),
        csv.clone(),
    )
    .await;
    assert_eq!(v["new_fills"], 0);
    assert_eq!(v["new_income"], 0);
    assert_eq!(stats(&app, &cookie, 480).await, before);

    for (name, file) in [("fills.csv", csv), ("fills.xlsx", xlsx)] {
        let (app2, _state2, _d2) = super::app().await;
        let cookie2 = login(&app2).await;
        let v = import(
            &app2,
            &cookie2,
            name,
            json!({"new_account": {"label": "Restored", "exchange": "binance"}}),
            file,
        )
        .await;
        assert_eq!(v["created_account"], true, "{name}");
        assert_eq!(v["errors"], 0, "{name}");
        for tz in [480, 0, -300] {
            let a = stats(&app, &cookie, tz).await;
            let b = stats(&app2, &cookie2, tz).await;
            assert_eq!(a, b, "{name}, tz {tz}");
        }
        // The new account is a manual one: listed, with its trades, never synced.
        let (_, list, _) = call(&app2, "GET", "/api/accounts", json!({}), Some(&cookie2)).await;
        assert_eq!(list[0]["account_kind"], "manual");
        assert_eq!(list[0]["label"], "Restored");
        assert!(list[0]["key_check"].is_null());
        assert_eq!(list[0]["no_sync"], true, "the app offers no sync");
        let (st, _, _) = call(
            &app2,
            "POST",
            &format!("/api/accounts/{}/sync", list[0]["id"]),
            json!({}),
            Some(&cookie2),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn undo_in_the_app_deletes_exactly_the_imported_rows() {
    let (app, state, _d) = app().await;
    let cookie = login(&app).await;
    seed(&state).await;
    let synced: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM fills")
        .fetch_one(&state.db)
        .await
        .unwrap();
    let before = stats(&app, &cookie, 0).await;
    let file = "Date(UTC),Symbol,Side,Price,Quantity,Fee,Fee Coin,Realized Profit\n\
                2024-06-01 10:00:00,SOLUSDT,BUY,150,10,0.6,USDT,0\n\
                2024-06-01 12:00:00,SOLUSDT,SELL,160,10,0.64,USDT,100\n";
    let v = import(
        &app,
        &cookie,
        "old.csv",
        json!({"account": 1}),
        file.as_bytes().to_vec(),
    )
    .await;
    assert_eq!(v["new_fills"], 2);
    let tagged: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM fills WHERE import_id IS NOT NULL")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(tagged, 2);
    let mid = stats(&app, &cookie, 0).await;
    assert_eq!(
        mid["summary"]["n"].as_u64().unwrap(),
        before["summary"]["n"].as_u64().unwrap() + 1
    );
    let (st, b) = raw(
        &app,
        "DELETE",
        &format!("/api/p/import.csv/imports/{}", v["import_id"]),
        vec![],
        &cookie,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM fills")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(left, synced);
    assert_eq!(stats(&app, &cookie, 0).await, before);
    // Exports and the review work on the result.
    let (st, html) = raw(
        &app,
        "GET",
        "/api/p/export.reports/review?year=2025&lang=en",
        vec![],
        &cookie,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8(html).unwrap();
    assert!(html.contains("2025 trading review") && html.contains("<svg"));
    let (st, tax, _) = call(
        &app,
        "GET",
        "/api/p/export.reports/tax?year=2025",
        json!({}),
        Some(&cookie),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        (tax["total"]["net"].as_f64().unwrap() - before["yearly"][0]["net"].as_f64().unwrap())
            .abs()
            < 1e-6
    );
}

#[tokio::test]
async fn a_manual_account_is_never_key_checked() {
    let (app, state, _d) = app().await;
    let cookie = login(&app).await;
    let file = sealpilot_plugin_import_csv::TEMPLATE.as_bytes().to_vec();
    let v = import(
        &app,
        &cookie,
        "t.csv",
        json!({"new_account": {"label": "Paper"}}),
        file,
    )
    .await;
    let id = v["account"].as_i64().unwrap();
    let o = crate::keycheck::check_now(&state, id).await.unwrap();
    assert!(matches!(o, crate::keycheck::Outcome::Skipped { .. }));
    let (_, list, _) = call(&app, "GET", "/api/accounts", json!({}), Some(&cookie)).await;
    assert_eq!(list[0]["exchange"], "other");
    assert_eq!(list[0]["trades"], 1);
}
