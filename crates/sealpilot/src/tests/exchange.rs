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
    for ex in ["okx", "binance", "bybit", "gate", "hyperliquid"] {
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
