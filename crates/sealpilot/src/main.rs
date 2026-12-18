//! SealPilot server: API + embedded web UI + (later) the live monitor, one SQLite file.

mod api;
mod auth;
mod config;
mod crypto;
mod history_api;
mod monitor;
mod push;
mod sync;
mod web;

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::SqlitePool;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::Mutex;
use tower_http::set_header::SetResponseHeaderLayer;

pub struct AppState {
    pub db: SqlitePool,
    pub sealer: crypto::Sealer,
    pub exchange: sealpilot_exchange::Client,
    pub secure_cookie: bool,
    /// One-time token required by the first-run setup; None once an admin exists.
    pub setup_token: Mutex<Option<String>>,
    pub login_failures: Mutex<Vec<Instant>>,
    /// Accounts with a sync running.
    pub syncing: std::sync::Mutex<std::collections::HashSet<i64>>,
    /// Accounts with a Binance history download running.
    pub history_running: std::sync::Mutex<std::collections::HashSet<i64>>,
    pub monitor: monitor::Monitor,
    /// For browser push requests.
    pub push_http: reqwest::Client,
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// JSON error: {"error": "...", "details": ...}. Messages never contain secrets.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
    details: Option<Value>,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            details: None,
        }
    }
    pub fn with_details(status: StatusCode, message: impl Into<String>, details: Value) -> Self {
        Self {
            status,
            message: message.into(),
            details: Some(details),
        }
    }
    pub fn internal() -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        tracing::error!("database: {e}");
        Self::internal()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({"error": self.message});
        if let Some(d) = self.details {
            body["details"] = d;
        }
        (self.status, Json(body)).into_response()
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    let api = Router::new()
        .route("/session", get(auth::session_info))
        .route("/setup", post(auth::setup))
        .route("/login", post(auth::login))
        .route("/logout", post(auth::logout))
        .route("/accounts", get(api::list_accounts).post(api::add_account))
        .route("/accounts/{id}", delete(api::delete_account))
        .route("/settings/rules", get(api::get_rules).put(api::put_rules))
        .route("/channels", get(api::list_channels).post(api::add_channel))
        .route(
            "/channels/{id}",
            delete(api::delete_channel).patch(api::patch_channel),
        )
        .route("/channels/telegram-lookup", post(api::telegram_lookup))
        .route("/channels/{id}/test", post(api::test_channel))
        .route("/accounts/{id}/sync", post(history_api::sync_now))
        .route(
            "/accounts/{id}/history-download",
            post(history_api::start_history_download),
        )
        .route(
            "/accounts/{id}/history-jobs",
            get(history_api::history_jobs),
        )
        .route(
            "/accounts/{id}/import",
            post(history_api::import_files).layer(axum::extract::DefaultBodyLimit::max(64 << 20)),
        )
        .route("/dashboard", get(history_api::dashboard))
        .route("/trips", get(history_api::trips))
        .route("/candles", get(history_api::candles))
        .route("/live", get(history_api::live))
        .route("/alerts", get(history_api::alerts))
        .route("/push/key", get(push::public_key))
        .route("/push", get(push::list).post(push::subscribe))
        .route("/push/{id}", axum::routing::delete(push::remove))
        .route("/push/{id}/test", post(push::test))
        .route(
            "/report",
            get(history_api::report_preview).post(history_api::report_send),
        )
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ));
    Router::new()
        .route("/health", get(|| async { Json(json!({"ok": true, "version": env!("CARGO_PKG_VERSION")})) }))
        .nest("/api", api)
        .fallback(web::serve)
        .layer(SetResponseHeaderLayer::overriding(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"),
        ))
        .layer(SetResponseHeaderLayer::overriding(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")))
        .layer(SetResponseHeaderLayer::overriding(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer")))
        .layer(SetResponseHeaderLayer::overriding(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY")))
        .with_state(state)
}

pub async fn open_db(path: &std::path::Path) -> anyhow::Result<SqlitePool> {
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let cfg = config::Config::from_env()?;
    let db = open_db(&cfg.data_dir.join("sealpilot.db")).await?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("add-account") {
        return cli_add_account(&args[1..], new_state(&cfg, db)).await;
    }
    let state = new_state(&cfg, db);
    tokio::spawn(sync::scheduler(state.clone()));
    tokio::spawn(monitor::run(state.clone()));
    if !auth::user_exists(&state)
        .await
        .map_err(|e| anyhow::anyhow!("{e:?}"))?
    {
        let token = auth::random_token()[..16].to_string();
        tracing::warn!("first run: open the web UI and enter this setup token to create the admin password: {token}");
        *state.setup_token.lock().await = Some(token);
    }
    let listener = tokio::net::TcpListener::bind(&cfg.bind).await?;
    tracing::info!("listening on http://{}", cfg.bind);
    axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

fn new_state(cfg: &config::Config, db: SqlitePool) -> Arc<AppState> {
    Arc::new(AppState {
        db,
        sealer: crypto::Sealer::new(&cfg.master_key),
        exchange: sealpilot_exchange::Client::new(),
        secure_cookie: cfg.secure_cookie,
        setup_token: Mutex::new(None),
        login_failures: Mutex::new(Vec::new()),
        syncing: Default::default(),
        history_running: Default::default(),
        monitor: Default::default(),
        push_http: Default::default(),
    })
}

/// `sealpilot add-account okx|binance <label>`: reads KEY=, SECRET= and (OKX) PASSPHRASE= lines from stdin,
/// so the key never appears in the command line or the shell history. Runs the first sync before returning.
async fn cli_add_account(args: &[String], state: Arc<AppState>) -> anyhow::Result<()> {
    use std::io::Read;
    let (Some(exchange), Some(label)) = (args.first(), args.get(1)) else {
        anyhow::bail!("usage: sealpilot add-account okx|binance <label>   (key lines on stdin: KEY=, SECRET=, PASSPHRASE=)");
    };
    let ex = sealpilot_exchange::Exchange::parse(exchange)
        .ok_or_else(|| anyhow::anyhow!("exchange must be okx or binance"))?;
    let exists: Option<i64> =
        sqlx::query_scalar("SELECT id FROM accounts WHERE exchange = ? AND label = ?")
            .bind(ex.as_str())
            .bind(label.trim())
            .fetch_optional(&state.db)
            .await?;
    if let Some(id) = exists {
        anyhow::bail!("account {id} already has this exchange and label; remove it in the web UI first to replace the key");
    }
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let mut vals = std::collections::HashMap::new();
    for line in input.lines() {
        if let Some((k, v)) = line.split_once('=') {
            vals.insert(k.trim().to_ascii_uppercase(), v.trim().to_string());
        }
    }
    let creds = sealpilot_exchange::Credentials {
        key: vals.get("KEY").cloned().unwrap_or_default(),
        secret: vals.get("SECRET").cloned().unwrap_or_default(),
        passphrase: vals.get("PASSPHRASE").cloned().filter(|p| !p.is_empty()),
    };
    let (id, check) = api::store_account(&state, ex, label.trim(), creds)
        .await
        .map_err(|e| match e.details {
            Some(d) => anyhow::anyhow!("{}: {d}", e.message),
            None => anyhow::anyhow!("{}", e.message),
        })?;
    println!(
        "added account {id} ({}), {}",
        check.account_kind,
        match check.ip_restricted {
            Some(true) => "key bound to an IP",
            Some(false) => "key NOT bound to an IP: bind it to this server's IP on the exchange",
            None => "IP binding unknown",
        }
    );
    match sync::sync_account(&state, id).await {
        Ok(()) => {
            let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM trips WHERE account_id = ?")
                .bind(id)
                .fetch_one(&state.db)
                .await?;
            println!("first sync done: {n} closed trades");
        }
        Err(e) => println!("first sync failed (the server retries every hour): {e:#}"),
    }
    Ok(())
}

async fn shutdown() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    async fn app() -> (Router, Arc<AppState>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db = open_db(&dir.path().join("t.db")).await.unwrap();
        let state = Arc::new(AppState {
            db,
            sealer: crypto::Sealer::new(&[1; 32]),
            exchange: sealpilot_exchange::Client::new(),
            secure_cookie: false,
            setup_token: Mutex::new(Some("tok".into())),
            login_failures: Mutex::new(Vec::new()),
            syncing: Default::default(),
            history_running: Default::default(),
            monitor: Default::default(),
            push_http: Default::default(),
        });
        (router(state.clone()), state, dir)
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        body: Value,
        cookie: Option<&str>,
    ) -> (StatusCode, Value, Option<String>) {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(c) = cookie {
            req = req.header("cookie", c);
        }
        let res = app
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let set_cookie = res
            .headers()
            .get("set-cookie")
            .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_string());
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            set_cookie,
        )
    }

    #[tokio::test]
    async fn setup_login_and_guarded_routes() {
        let (app, _, _d) = app().await;
        let (st, v, _) = call(&app, "GET", "/api/session", json!({}), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["setup_needed"], true);

        let (st, _, _) = call(&app, "GET", "/api/accounts", json!({}), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        let (st, _, _) = call(
            &app,
            "POST",
            "/api/setup",
            json!({"setup_token": "bad", "password": "long enough pw"}),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _, _) = call(
            &app,
            "POST",
            "/api/setup",
            json!({"setup_token": "tok", "password": "short"}),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, cookie) = call(
            &app,
            "POST",
            "/api/setup",
            json!({"setup_token": "tok", "password": "long enough pw"}),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let cookie = cookie.unwrap();

        let (st, _, _) = call(
            &app,
            "POST",
            "/api/setup",
            json!({"setup_token": "tok", "password": "another long pw"}),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);

        let (st, v, _) = call(&app, "GET", "/api/accounts", json!({}), Some(&cookie)).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v, json!([]));

        let (st, _, _) = call(
            &app,
            "POST",
            "/api/login",
            json!({"password": "wrong password"}),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (st, _, c2) = call(
            &app,
            "POST",
            "/api/login",
            json!({"password": "long enough pw"}),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(c2.is_some());
    }

    #[tokio::test]
    async fn login_rate_limit() {
        let (app, _, _d) = app().await;
        call(
            &app,
            "POST",
            "/api/setup",
            json!({"setup_token": "tok", "password": "long enough pw"}),
            None,
        )
        .await;
        for _ in 0..5 {
            call(
                &app,
                "POST",
                "/api/login",
                json!({"password": "nope nope nope"}),
                None,
            )
            .await;
        }
        let (st, _, _) = call(
            &app,
            "POST",
            "/api/login",
            json!({"password": "long enough pw"}),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn rules_round_trip_and_validation() {
        let (app, _, _d) = app().await;
        let (_, _, cookie) = call(
            &app,
            "POST",
            "/api/setup",
            json!({"setup_token": "tok", "password": "long enough pw"}),
            None,
        )
        .await;
        let c = cookie.unwrap();
        let (st, v, _) = call(&app, "GET", "/api/settings/rules", json!({}), Some(&c)).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["max_loss_usd"], 50.0);
        let (st, _, _) = call(
            &app,
            "PUT",
            "/api/settings/rules",
            json!({"max_loss_usd": 0}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, v, _) = call(
            &app,
            "PUT",
            "/api/settings/rules",
            json!({"max_loss_usd": 80}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["max_loss_usd"], 80.0);
    }

    #[tokio::test]
    async fn channel_secret_is_sealed_and_never_listed() {
        let (app, state, _d) = app().await;
        let (_, _, cookie) = call(
            &app,
            "POST",
            "/api/setup",
            json!({"setup_token": "tok", "password": "long enough pw"}),
            None,
        )
        .await;
        let c = cookie.unwrap();
        // A local stand-in for a webhook: /ok accepts, /no refuses.
        let hook = axum::Router::new()
            .route("/ok", post(|| async { StatusCode::NO_CONTENT }))
            .route(
                "/no",
                post(|| async { (StatusCode::UNAUTHORIZED, r#"{"message":"bad token"}"#) }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, hook).await.unwrap() });
        let (st, v, _) = call(&app, "POST", "/api/channels",
            json!({"config": {"kind": "discord", "webhook_url": format!("http://{addr}/no?t=SECRET-TOKEN")}}), Some(&c)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
        assert!(v["error"].as_str().unwrap().contains("bad token"), "{v}");
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM channels")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(n, 0, "a channel whose test failed is not saved");
        let (st, v, _) = call(&app, "POST", "/api/channels",
            json!({"config": {"kind": "discord", "webhook_url": format!("http://{addr}/ok?t=SECRET-TOKEN")}}), Some(&c)).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let stored: String = sqlx::query_scalar("SELECT secret FROM channels")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert!(!stored.contains("SECRET-TOKEN"));
        let (_, v, _) = call(&app, "GET", "/api/channels", json!({}), Some(&c)).await;
        assert!(!v.to_string().contains("SECRET-TOKEN"));
        assert_eq!(
            (v[0]["kind"].as_str(), v[0]["label"].as_str()),
            (Some("discord"), Some("Discord")),
            "default name"
        );
        let id = v[0]["id"].as_i64().unwrap();
        let (st, _, _) = call(
            &app,
            "PATCH",
            &format!("/api/channels/{id}"),
            json!({"enabled": false}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let (_, v, _) = call(&app, "GET", "/api/channels", json!({}), Some(&c)).await;
        assert_eq!(v[0]["enabled"], false);
    }

    #[tokio::test]
    async fn security_headers_present() {
        let (app, _, _d) = app().await;
        let res = app
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(res.headers().get("content-security-policy").is_some());
        assert_eq!(res.headers().get("x-frame-options").unwrap(), "DENY");
    }

    #[tokio::test]
    async fn live_view_and_alerts() {
        let (app, state, _d) = app().await;
        for path in ["/api/live", "/api/alerts", "/api/dashboard", "/api/trips"] {
            let (st, _, _) = call(&app, "GET", path, json!({}), None).await;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "{path}");
        }
        let (_, _, cookie) = call(
            &app,
            "POST",
            "/api/setup",
            json!({"setup_token": "tok", "password": "long enough pw"}),
            None,
        )
        .await;
        let c = cookie.unwrap();
        let (st, v, _) = call(&app, "GET", "/api/live", json!({}), Some(&c)).await;
        assert_eq!(st, StatusCode::OK);
        assert!(v.is_null(), "no check has run yet");
        // An alert is stored even with no channel configured.
        let rules = sealpilot_core::RuleSettings {
            alert_lang: "zh".into(),
            ..Default::default()
        };
        let alert = sealpilot_core::live::Alert {
            rule: "daily_limit".into(),
            key: "daily_stop|1".into(),
            ts: 1,
            message: sealpilot_core::live::Message::DailyLimit {
                day_pnl: -160.0,
                limit: 150.0,
            },
        };
        monitor::send(&state, &rules, vec![alert]).await;
        let (_, v, _) = call(&app, "GET", "/api/alerts", json!({}), Some(&c)).await;
        assert_eq!(v[0]["rule"], "daily_limit");
        assert!(v[0]["text"].as_str().unwrap().contains("单日亏损上限"));
    }

    #[tokio::test]
    async fn push_devices_and_report() {
        let (app, state, _d) = app().await;
        let (_, _, cookie) = call(
            &app,
            "POST",
            "/api/setup",
            json!({"setup_token": "tok", "password": "long enough pw"}),
            None,
        )
        .await;
        let c = cookie.unwrap();
        let (st, v, _) = call(&app, "GET", "/api/push/key", json!({}), Some(&c)).await;
        assert_eq!(st, StatusCode::OK);
        let key = v["public_key"].as_str().unwrap().to_string();
        let (_, v, _) = call(&app, "GET", "/api/push/key", json!({}), Some(&c)).await;
        assert_eq!(v["public_key"], key.as_str(), "the key is kept");
        let sub = json!({"endpoint": "https://push.example.net/x", "keys": {"p256dh": "BPq", "auth": "aa"}});
        let (st, _, _) = call(
            &app,
            "POST",
            "/api/push",
            json!({"subscription": sub, "label": "Firefox"}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        // The same browser subscribing again replaces its entry.
        call(
            &app,
            "POST",
            "/api/push",
            json!({"subscription": sub, "label": "Firefox"}),
            Some(&c),
        )
        .await;
        let (_, v, _) = call(&app, "GET", "/api/push", json!({}), Some(&c)).await;
        assert_eq!(v.as_array().unwrap().len(), 1);
        assert!(
            v[0].get("secret").is_none() && !v.to_string().contains("push.example"),
            "endpoints are not listed"
        );
        let stored: String = sqlx::query_scalar("SELECT secret FROM push_subscriptions")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert!(
            !stored.contains("push.example"),
            "the subscription is sealed"
        );
        let id = v[0]["id"].as_i64().unwrap();
        let (st, _, _) = call(
            &app,
            "DELETE",
            &format!("/api/push/{id}"),
            json!({}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let (st, v, _) = call(&app, "GET", "/api/report", json!({}), Some(&c)).await;
        assert_eq!(st, StatusCode::OK);
        assert!(v["text"]
            .as_str()
            .unwrap()
            .contains("No trades closed today"));
    }
}
