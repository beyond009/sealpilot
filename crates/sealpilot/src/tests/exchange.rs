//! The exchange adapters and the history sync inside the app: they start with the app, adding an account
//! checks the key through the adapter (signing through the vault), and a failed check leaves nothing behind.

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

#[tokio::test]
async fn adapters_and_the_sync_run_with_the_app() {
    let (_app, state, _dir) = app().await;
    let names: Vec<String> = state
        .kernel
        .services_of::<dyn sealpilot_kernel::exchange::ExchangeAdapter>()
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    for ex in [
        "okx",
        "binance",
        "bybit",
        "gate",
        "hyperliquid",
        "bitget",
        "deribit",
    ] {
        assert!(names.iter().any(|n| n == ex), "{ex}: {names:?}");
    }
    assert!(state
        .kernel
        .service::<dyn sealpilot_kernel::exchange::HistorySync>()
        .is_some());
}

#[tokio::test]
async fn a_failed_key_check_removes_the_account_and_the_secret_never_shows() {
    let (app, state, _dir) = app().await;
    let cookie = login(&app).await;
    // Tests cannot reach an exchange: the check fails at the network, after signing through the vault.
    let (st, v, _) = call(
        &app,
        "POST",
        "/api/accounts",
        json!({"exchange": "okx", "label": "Main", "key": "PUBKEY", "secret": "TOPSECRET-777", "passphrase": "PASS-777"}),
        Some(&cookie),
    )
    .await;
    assert!(!st.is_success(), "{st} {v}");
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(n, 0, "the pending row is removed");
    assert!(!v.to_string().contains("TOPSECRET") && !v.to_string().contains("PASS-777"));
    state.kernel.flush_audit().await;
    let log = format!("{:?}", state.kernel.audit_log(None, 500).await.unwrap());
    assert!(log.contains("exchange.okx"), "the adapter did the check");
    assert!(!log.contains("TOPSECRET") && !log.contains("PASS-777"));
    let rows: Vec<String> = sqlx::query_scalar("SELECT payload FROM kernel_event_log")
        .fetch_all(&state.db)
        .await
        .unwrap();
    assert!(!rows.concat().contains("TOPSECRET"));
}

#[tokio::test]
async fn with_the_adapter_off_accounts_cannot_be_added() {
    let (app, state, _dir) = app().await;
    let cookie = login(&app).await;
    state.kernel.disable("exchange.bybit").await.unwrap();
    let (st, v, _) = call(
        &app,
        "POST",
        "/api/accounts",
        json!({"exchange": "bybit", "label": "B", "key": "k", "secret": "s"}),
        Some(&cookie),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert!(v.to_string().contains("exchange.bybit"));
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn sync_routes_go_through_the_plugin() {
    let (app, state, _dir) = app().await;
    let cookie = login(&app).await;
    sqlx::query("INSERT INTO accounts (exchange, label, account_kind, secret, created_at) VALUES ('binance', 'B', 'binance_um', '', 0)")
        .execute(&state.db)
        .await
        .unwrap();
    let (st, v, _) = call(
        &app,
        "GET",
        "/api/accounts/1/history-jobs",
        json!({}),
        Some(&cookie),
    )
    .await;
    assert!(st.is_success(), "{st} {v}");
    assert_eq!(v, json!([]));
    state.kernel.disable("sync.history").await.unwrap();
    let (st, _, _) = call(
        &app,
        "POST",
        "/api/accounts/1/sync",
        json!({}),
        Some(&cookie),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
}

/// A closed position's `trade.closed` carries the synced trip (fee and funding split) and its history key, and
/// `account.event` carries what the stream said.
#[tokio::test]
async fn trade_closed_carries_the_synced_trip() {
    let (_app, state, _dir) = app().await;
    sqlx::query("INSERT INTO accounts (id, exchange, label, account_kind, secret, created_at) VALUES (1, 'okx', 'Main', 'okx', '', 0)")
        .execute(&state.db)
        .await
        .unwrap();
    let synced = json!({
        "key": "T-9", "inst": "ETH-USDT-SWAP", "base": "ETH", "dir": "long", "opened_ms": 1_000_000,
        "closed_ms": 2_000_000, "entry_px": 2000.0, "exit_px": 2100.0, "max_qty": 1.0, "notional": 2000.0,
        "gross": 100.0, "fee": -2.5, "funding": -0.5, "net": 97.0, "liquidated": false, "carried": false,
        "leverage": null, "facts": null
    });
    sqlx::query("INSERT INTO trips (account_id, key, source, opened_ms, closed_ms, net, data) VALUES (1, 'T-9', 'fills', 1000000, 2000000, 97.0, ?)")
        .bind(synced.to_string())
        .execute(&state.db)
        .await
        .unwrap();
    let live: sealpilot_core::live::LiveTrip = serde_json::from_value(json!({
        "key": "1|ETH-USDT-SWAP|long", "account": 1, "inst": "ETH-USDT-SWAP", "base": "ETH", "dir": "long",
        "first_seen": 1_000_500, "opened_ms": 1_000_400, "entry": 2000.0, "mark": 2101.0, "qty": 0.0, "upl": 0.0,
        "notional": 0.0, "last_qty": 1.0, "last_upl": 99.0, "max_qty": 1.0, "max_notional": 2000.0,
        "stop_frac": 0.0, "stop_loss": 0.0, "closed_ms": 2_000_100
    }))
    .unwrap();
    let mut tap = state.kernel.subscribe();
    let r = sealpilot_kernel::exchange::CloseResult {
        pnl: 97.2,
        liquidated: false,
    };
    crate::plug::emit::closed(&state, &live, Some(&r)).await;
    crate::plug::rules_sink::account_event(
        &state,
        1,
        5,
        &sealpilot_exchange::stream::Event::AlgoChanged,
    )
    .await;
    let mut closed = None;
    let mut account = None;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while closed.is_none() || account.is_none() {
        let e = tokio::time::timeout_at(deadline, tap.recv())
            .await
            .expect("events in time")
            .unwrap();
        match e.event.as_str() {
            "trade.closed" => closed = Some(e.payload),
            "account.event" => account = Some(e.payload),
            _ => {}
        }
    }
    let c = closed.unwrap();
    assert_eq!(c["history_key"], "T-9", "{c}");
    assert_eq!(c["trip"]["fee"], -2.5);
    assert_eq!(c["trip"]["funding"], -0.5);
    assert_eq!(c["trip"]["net"], 97.0);
    assert_eq!(c["reported"]["pnl"], 97.2);
    assert_eq!(c["key"], "1|ETH-USDT-SWAP|long|1000400");
    assert_eq!(c["seen"]["closed_ms"], 2_000_100);
    assert_eq!(c["seen"]["max_notional"], 2000.0);
    assert_eq!(account.unwrap()["event"]["type"], "algo_changed");
}
