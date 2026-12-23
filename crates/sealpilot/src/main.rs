//! SealPilot server: API + embedded web UI + (later) the live monitor, one SQLite file.

mod alert_sink;
mod api;
mod auth;
mod backup;
mod config;
mod crypto;
mod custom_rules;
mod history_api;
mod journal;
mod keycheck;
mod monitor;
mod ops;
mod plug;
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

// Built-in plugins register themselves at link time; this keeps them linked.
use sealpilot_plugin_ai_all as _;
use sealpilot_plugin_health_ios_shortcut as _;
use sealpilot_plugin_notify_all as _;

/// The page's Content-Security-Policy. The script hash is the plugin sandbox bootstrap
/// (`web/packages/plugin-client`, `BOOTSTRAP_SHA256`); `blob:` runs the sandbox runtime and plugin bundles.
pub const CSP: &str = "default-src 'self'; script-src 'self' 'sha256-xl18r3Hg2ckfyG9x1BFPmIeJKgJOmeRrPvA5mwojkZA=' blob:; img-src 'self' data: blob:; font-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

pub struct AppState {
    pub db: SqlitePool,
    pub sealer: crypto::Sealer,
    pub secure_cookie: bool,
    /// One-time token required by the first-run setup; None once an admin exists.
    pub setup_token: Mutex<Option<String>>,
    pub login_failures: Mutex<Vec<Instant>>,
    pub monitor: monitor::Monitor,
    /// The watchdog's memory and the pipeline self-test.
    pub ops: ops::Ops,
    /// Key re-checks: one at a time, spaced out.
    pub keycheck: keycheck::Checker,
    /// The plugin kernel (RFC 0001), on the same database.
    pub kernel: Arc<sealpilot_kernel::Kernel>,
    pub plug: plug::Plug,
    /// Encrypted backups: the local folder, one run at a time, the GitHub transport.
    pub backup: backup::Backups,
}

pub fn now_ms() -> i64 {
    #[cfg(test)]
    if let Some(t) = golden::clock::now() {
        return t;
    }
    chrono::Utc::now().timestamp_millis()
}

/// Golden tests of the trading core (fixed clock above; see docs/rfc/notes/golden-trading.md).
#[cfg(test)]
#[path = "../tests/golden/mod.rs"]
mod golden;

/// JSON error: {"error": "...", "details": ...}. Messages never contain secrets.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
    details: Option<Value>,
    /// Key-check problems with their codes (`issues` in the body), next to the English `details`.
    issues: Option<Box<Value>>,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            details: None,
            issues: None,
        }
    }
    pub fn with_details(status: StatusCode, message: impl Into<String>, details: Value) -> Self {
        Self {
            status,
            message: message.into(),
            details: Some(details),
            issues: None,
        }
    }
    pub fn with_issues(mut self, issues: Value) -> Self {
        self.issues = Some(Box::new(issues));
        self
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
        if let Some(i) = self.issues {
            body["issues"] = *i;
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
        .route("/settings/tz", axum::routing::put(api::put_browser_zone))
        .route("/backup", get(backup::get).put(backup::put_settings))
        .route("/backup/run", post(backup::run_now))
        .route(
            "/custom-rules",
            get(custom_rules::rules_alias).post(custom_rules::rules_alias),
        )
        // The trial period lives in sealpilot.trial; its old addresses stay for the browser and scripts.
        .route("/trial", axum::routing::any(plug::trial_alias))
        .route("/trial/{*rest}", axum::routing::any(plug::trial_alias))
        // rules.custom's old addresses.
        .route("/custom-rules/spec", get(custom_rules::spec_alias))
        .route("/custom-rules/test", post(custom_rules::test_alias))
        .route(
            "/custom-rules/{id}",
            axum::routing::put(custom_rules::rule_alias).delete(custom_rules::rule_alias),
        )
        .route("/channels", get(api::list_channels).post(api::add_channel))
        .route(
            "/channels/{id}",
            delete(api::delete_channel).patch(api::patch_channel),
        )
        .route("/channels/telegram-lookup", post(api::telegram_lookup))
        .route("/channels/{id}/test", post(api::test_channel))
        .route("/accounts/{id}/sync", post(history_api::sync_now))
        .route("/accounts/{id}/key-check", post(api::key_check_now))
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
        .route("/live/refresh", post(history_api::live_refresh))
        .route("/live/stream", get(history_api::live_stream))
        .route("/alerts", get(history_api::alerts))
        .route("/rules/engines", get(plug::rule_engines))
        .route("/push/key", get(push::public_key))
        .route("/push", get(push::list).post(push::subscribe))
        .route("/push/{id}", axum::routing::delete(push::remove))
        .route("/push/{id}/test", post(push::test))
        .route("/trade/fills", get(history_api::trade_fills))
        // The journal plugins' old addresses (journal.notes, journal.plans).
        .route(
            "/trade/notes",
            get(journal::notes_alias).put(journal::notes_alias),
        )
        .route("/trade/observed-stops", get(journal::observed_stops))
        .route(
            "/plans",
            get(journal::plans_alias).put(journal::plans_alias),
        )
        .route(
            "/settings/app-url",
            axum::routing::put(journal::put_app_url),
        )
        .route(
            "/journal/tags",
            get(journal::tags_alias).put(journal::tags_alias),
        )
        .route("/journal/tags/rename", post(journal::rename_alias))
        // Public heartbeat for an outside checker: `{ok, monitor_age_s, version}` only (ops::health).
        .route("/health", get(ops::health))
        // iPhone Health days (the session's view; it was `GET /api/health` before the heartbeat took that path).
        .route("/health/days", get(plug::health::get))
        .route("/ops/status", get(ops::status))
        .route(
            "/ops/selftest",
            post(ops::run_selftest).put(ops::put_selftest),
        )
        .route(
            "/health/token",
            post(plug::health::new_token).delete(plug::health::delete_token),
        )
        .route(
            "/report",
            get(history_api::report_preview).post(history_api::report_send),
        )
        .nest("/kernel", plug::api::routes().merge(plug::llm::routes()))
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ));
    Router::new()
        .route(
            "/health",
            get(|| async { Json(json!({"ok": true, "version": env!("CARGO_PKG_VERSION")})) }),
        )
        .nest("/api", api)
        // The MCP connector for outside agents: its own token, no session cookie.
        .route("/mcp", axum::routing::any(plug::mcp_alias))
        .route("/mcp/{token}", axum::routing::any(plug::mcp_alias))
        // iPhone Health, sent by a Shortcut: its own token, no session cookie, a small body.
        .route(
            "/hook/health",
            post(plug::health::hook).layer(axum::extract::DefaultBodyLimit::max(
                plug::health::BODY_LIMIT,
            )),
        )
        .route(
            "/hook/health/{token}",
            post(plug::health::hook_with_token).layer(axum::extract::DefaultBodyLimit::max(
                plug::health::BODY_LIMIT,
            )),
        )
        // The installable app's manifest, compiled in (web.rs); the service worker and the rest come from the build.
        .route("/site.webmanifest", get(web::manifest))
        // Plugin browser bundles, for enabled plugins only.
        .route("/plugins/{id}/{*file}", get(plug::api::bundle))
        .fallback(web::serve)
        .with_state(state.clone())
        // Plugin routes: /api/p/<id>/ (session) and /hook/<id>/ (token, body cap, rate).
        .merge(state.kernel.router())
        .layer(SetResponseHeaderLayer::overriding(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::X_FRAME_OPTIONS,
            HeaderValue::from_static("DENY"),
        ))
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
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Before the config and the database: restore may replace the database, and needs no master key (nor makes one).
    if args.first().map(String::as_str) == Some("restore") {
        return backup::cli_restore(
            &args[1..],
            &config::data_dir_from_env().join("sealpilot.db"),
        )
        .await;
    }
    let cfg = config::Config::from_env()?;
    let db = open_db(&cfg.data_dir.join("sealpilot.db")).await?;
    if args.first().map(String::as_str) == Some("backup") {
        return backup::cli_backup(
            &args[1..],
            db,
            crypto::Sealer::new(&cfg.master_key),
            backup::dir_from_env(&cfg.data_dir),
        )
        .await;
    }
    if args.first().map(String::as_str) == Some("add-account") {
        let state = new_state(&cfg, db).await?;
        plug::ready(&state).await;
        return cli_add_account(&args[1..], state).await;
    }
    let state = new_state(&cfg, db).await?;
    plug::ready(&state).await;
    // Stores and delivers the rules engines' `rule.broken@1`.
    plug::rules_sink::spawn(state.clone());
    tokio::spawn(monitor::run(state.clone()));
    // Watches the monitor and the streams; runs the weekly self-test when the owner turned it on.
    tokio::spawn(ops::run(state.clone()));
    // Re-checks every key's permissions once the kernel settles, then every 24 h.
    tokio::spawn(keycheck::run(state.clone()));
    // The daily encrypted backup, when the owner has turned it on.
    tokio::spawn(backup::run_scheduler(state.clone()));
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
    serve_until_stopped(
        listener,
        router(state.clone()),
        shutdown_signal(),
        HTTP_GRACE,
    )
    .await?;
    stop(&state).await;
    Ok(())
}

/// How long requests in flight get to finish after SIGTERM, before their connections are dropped.
const HTTP_GRACE: std::time::Duration = std::time::Duration::from_secs(5);
/// How long the plugins and then the database each get to stop.
const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

/// Serves until `signal` resolves, then lets requests in flight finish for at most `grace` ([`HTTP_GRACE`]): open
/// streams (a chat answer, a long poll) must not hold the process past the platform's SIGKILL.
async fn serve_until_stopped(
    listener: tokio::net::TcpListener,
    app: Router,
    signal: impl std::future::Future<Output = ()> + Send + 'static,
    grace: std::time::Duration,
) -> std::io::Result<()> {
    use std::future::IntoFuture;
    let (tx, mut rx) = tokio::sync::watch::channel(false);
    let serve = axum::serve(listener, app).with_graceful_shutdown(async move {
        signal.await;
        tracing::info!("shutting down: finishing requests in flight");
        let _ = tx.send(true);
    });
    tokio::select! {
        r = serve.into_future() => r,
        _ = async {
            let _ = rx.wait_for(|stopping| *stopping).await;
            tokio::time::sleep(grace).await;
        } => {
            tracing::warn!("shutting down: requests still open after {} ms were dropped", grace.as_millis());
            Ok(())
        }
    }
}

/// Stops the plugins (the audit trail is flushed), checkpoints the WAL and closes the database. Each step is
/// bounded so a stuck task cannot outlast the platform's drain window; anything cut off is a whole SQLite
/// transaction, rolled back on the next start.
async fn stop(state: &AppState) {
    let started = Instant::now();
    if tokio::time::timeout(STOP_GRACE, state.kernel.shutdown())
        .await
        .is_err()
    {
        tracing::warn!(
            "shutting down: plugins did not stop within {}s",
            STOP_GRACE.as_secs()
        );
    }
    // Fold the WAL into sealpilot.db, so the file on the volume is complete by itself. The kernel's plugin pool
    // keeps its own connections open, so closing ours alone would not checkpoint.
    match tokio::time::timeout(
        STOP_GRACE,
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(&state.db),
    )
    .await
    {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => tracing::warn!("shutting down: WAL checkpoint failed: {e}"),
        Err(_) => tracing::warn!(
            "shutting down: WAL checkpoint still busy after {}s",
            STOP_GRACE.as_secs()
        ),
    }
    if tokio::time::timeout(STOP_GRACE, state.db.close())
        .await
        .is_err()
    {
        tracing::warn!(
            "shutting down: the database was still busy after {}s",
            STOP_GRACE.as_secs()
        );
    }
    tracing::info!("stopped in {} ms", started.elapsed().as_millis());
}

async fn new_state(cfg: &config::Config, db: SqlitePool) -> anyhow::Result<Arc<AppState>> {
    build_state(
        db,
        crypto::Sealer::new(&cfg.master_key),
        cfg.secure_cookie,
        None,
        cfg.data_dir.clone(),
    )
    .await
}

/// The app state with the plugin kernel started on `db`. Plugins start in [`plug::ready`].
async fn build_state(
    db: SqlitePool,
    sealer: crypto::Sealer,
    secure_cookie: bool,
    setup_token: Option<String>,
    data_dir: std::path::PathBuf,
) -> anyhow::Result<Arc<AppState>> {
    let backup = backup::Backups::new(backup::dir_from_env(&data_dir));
    let (kernel, plug) = plug::start(&db, data_dir).await?;
    Ok(Arc::new(AppState {
        db,
        sealer,
        secure_cookie,
        setup_token: Mutex::new(setup_token),
        login_failures: Mutex::new(Vec::new()),
        monitor: Default::default(),
        ops: Default::default(),
        keycheck: Default::default(),
        kernel,
        plug,
        backup,
    }))
}

/// `sealpilot add-account <exchange> <label>`: reads KEY=, SECRET=, (OKX, Bitget) PASSPHRASE= and (Kraken, optional)
/// WS_KEY=, WS_SECRET= lines from stdin,
/// so the key never appears in the command line or the shell history. Runs the first sync before returning.
async fn cli_add_account(args: &[String], state: Arc<AppState>) -> anyhow::Result<()> {
    use std::io::Read;
    let (Some(exchange), Some(label)) = (args.first(), args.get(1)) else {
        anyhow::bail!("usage: sealpilot add-account okx|binance|bybit|gate|bitget|deribit|coinbase|kraken|tastytrade <label>   (key lines on stdin: KEY=, SECRET=, PASSPHRASE=)");
    };
    let ex = sealpilot_exchange::Exchange::parse(exchange)
        .ok_or_else(|| anyhow::anyhow!(sealpilot_exchange::Exchange::must_be()))?;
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
        ws_key: vals.get("WS_KEY").cloned().filter(|p| !p.is_empty()),
        ws_secret: vals.get("WS_SECRET").cloned().filter(|p| !p.is_empty()),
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
    let sync = state
        .kernel
        .service::<dyn sealpilot_kernel::exchange::HistorySync>()
        .ok_or_else(|| anyhow::anyhow!("the history sync plugin (sync.history) is off"))?;
    match sync.sync_now(id).await {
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

/// SIGTERM (what Docker, Railway and systemd send to stop the server) or Ctrl-C.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = term.recv() => {}
                    _ = tokio::signal::ctrl_c() => {}
                }
            }
            Err(e) => {
                tracing::warn!("cannot listen for SIGTERM: {e}");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
mod tests {
    mod exchange;
    mod io;
    mod keycheck;
    mod plugins;

    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    async fn app() -> (Router, Arc<AppState>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db = open_db(&dir.path().join("t.db")).await.unwrap();
        let state = build_state(
            db,
            crypto::Sealer::new(&[1; 32]),
            false,
            Some("tok".into()),
            dir.path().to_path_buf(),
        )
        .await
        .unwrap();
        plug::ready(&state).await;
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
    async fn manifest_is_served_with_its_content_type_without_a_session() {
        let (app, _, _d) = app().await;
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/site.webmanifest")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["content-type"], "application/manifest+json");
        assert_eq!(res.headers()["cache-control"], "no-cache");
        assert_eq!(res.headers()["x-content-type-options"], "nosniff");
        // default-src 'self' covers manifest-src and worker-src.
        assert!(res.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("default-src 'self'"));
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        let m: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(m["name"], "SealPilot");
        assert_eq!(m["display"], "standalone");
    }

    #[tokio::test]
    async fn setup_login_and_guarded_routes() {
        let (app, _, _d) = app().await;
        let (st, v, _) = call(&app, "GET", "/api/session", json!({}), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["setup_needed"], true);
        // The AGPL source offer is public, like the rest of this answer.
        assert!(v["source_url"]
            .as_str()
            .is_some_and(|u| u.starts_with("http")));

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

        // Time zone: UTC until the browser says, the browser's zone until one is set by hand.
        assert_eq!(v["tz_source"], "default");
        let (_, v, _) = call(
            &app,
            "PUT",
            "/api/settings/tz",
            json!({"name": "Asia/Shanghai"}),
            Some(&c),
        )
        .await;
        assert_eq!(
            (
                v["tz_name"].as_str(),
                v["tz_source"].as_str(),
                v["tz_offset_min"].as_i64()
            ),
            (Some("Asia/Shanghai"), Some("browser"), Some(480))
        );
        let (st, _, _) = call(
            &app,
            "PUT",
            "/api/settings/tz",
            json!({"name": "Mars/Base"}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let mut manual = v.clone();
        manual["tz_name"] = json!("America/New_York");
        manual["tz_source"] = json!("manual");
        let (st, v, _) = call(&app, "PUT", "/api/settings/rules", manual, Some(&c)).await;
        assert_eq!(st, StatusCode::OK);
        assert!(matches!(v["tz_offset_min"].as_i64(), Some(-300 | -240)));
        let (_, v, _) = call(
            &app,
            "PUT",
            "/api/settings/tz",
            json!({"name": "Asia/Shanghai"}),
            Some(&c),
        )
        .await;
        assert_eq!(v["tz_name"], "America/New_York");
        // The time zone and the 80 above both count as limit changes for the trial scorecard.
        let at: Option<String> = sqlx::query_scalar(
            "SELECT value FROM settings WHERE key = 'rule_thresholds_changed_at'",
        )
        .fetch_optional(&state.db)
        .await
        .unwrap();
        assert!(at.is_some_and(|v| v.parse::<i64>().is_ok()));
    }

    #[test]
    fn zone_offsets_follow_daylight_saving() {
        // jiff's bundled tz database: noon UTC on 2026-01-15 and 2026-07-15.
        let (jan, jul) = (1_768_478_400_000, 1_784_116_800_000);
        assert_eq!(api::zone_offset("America/New_York", jan), Some(-300));
        assert_eq!(api::zone_offset("America/New_York", jul), Some(-240));
        assert_eq!(api::zone_offset("Europe/London", jul), Some(60));
        assert_eq!(api::zone_offset("Asia/Kolkata", jan), Some(330));
        assert_eq!(api::zone_offset("UTC", 0), Some(0));
        assert_eq!(api::zone_offset("Mars/Base", jan), None);
    }

    #[tokio::test]
    async fn channel_secret_is_sealed_and_never_listed() {
        // The test message goes through `notify.discord` and the kernel's egress, to the fake transport.
        let (transport, _smtp) = plug::tests_net::fake_notify_net();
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
        transport.reply(
            "discord.com",
            sealpilot_kernel::testing::Reply {
                status: 401,
                body: r#"{"message":"bad token"}"#.into(),
                ..Default::default()
            },
        );
        let url = "https://discord.com/api/webhooks/1/SECRET-TOKEN";
        let (st, v, _) = call(
            &app,
            "POST",
            "/api/channels",
            json!({"config": {"kind": "discord", "webhook_url": url}}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
        assert!(v["error"].as_str().unwrap().contains("bad token"), "{v}");
        assert!(!v.to_string().contains("SECRET-TOKEN"), "{v}");
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM channels")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(n, 0, "a channel whose test failed is not saved");
        transport.reply("discord.com", Default::default());
        let (st, v, _) = call(
            &app,
            "POST",
            "/api/channels",
            json!({"config": {"kind": "discord", "webhook_url": url}}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let stored: String = sqlx::query_scalar("SELECT secret FROM channels")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert!(!stored.contains("SECRET-TOKEN"));
        let (_, v, _) = call(&app, "GET", "/api/channels", json!({}), Some(&c)).await;
        assert!(!v.to_string().contains("SECRET-TOKEN"));
        assert_eq!(
            (
                v[0]["kind"].as_str(),
                v[0]["label"].as_str(),
                v[0]["enabled"].as_bool()
            ),
            (Some("discord"), Some("Discord"), Some(true)),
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
    async fn live_stream_auth_snapshot_delta_alert_and_viewer_count() {
        use http_body_util::BodyExt;
        let (app, state, _d) = app().await;
        let (st, _, _) = call(&app, "GET", "/api/live/stream", json!({}), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        let (_, _, cookie) = call(
            &app,
            "POST",
            "/api/setup",
            json!({"setup_token": "tok", "password": "long enough pw"}),
            None,
        )
        .await;
        let c = cookie.unwrap();

        let view = monitor::LiveView {
            ts: 1_000,
            day_start: 0,
            day_pnl: std::collections::BTreeMap::new(),
            daily_limit: 100.0,
            max_loss: 50.0,
            trips: vec![],
            orders: vec![],
            failed: std::collections::BTreeMap::new(),
            streams: std::collections::BTreeMap::new(),
            polled: vec![],
        };
        *state.monitor.view.lock().unwrap() = Some(view);

        assert_eq!(state.monitor.viewer_count(), 0);
        let req = Request::builder()
            .method("GET")
            .uri("/api/live/stream")
            .header("cookie", &c)
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(res
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/event-stream"));
        assert_eq!(state.monitor.viewer_count(), 1);

        let mut body = res.into_body();
        async fn next_frame(b: &mut axum::body::Body) -> String {
            let frame = tokio::time::timeout(std::time::Duration::from_secs(2), b.frame())
                .await
                .expect("sse frame timeout")
                .expect("stream ended")
                .expect("frame error");
            String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap()
        }

        let f1 = next_frame(&mut body).await;
        assert!(f1.contains("\"type\":\"snapshot\""), "got {f1}");

        let _ = state.monitor.live_tx.send(monitor::LiveStreamMsg::Marks {
            ts: 2_000,
            updates: vec![monitor::MarkDelta {
                key: "1|BTC-USDT-SWAP|long".into(),
                mark: 99_000.0,
                upl: 12.5,
                notional: 990.0,
            }],
        });
        let f2 = next_frame(&mut body).await;
        assert!(f2.contains("\"type\":\"marks\""), "got {f2}");
        assert!(f2.contains("99000"), "got {f2}");

        let rules = sealpilot_core::RuleSettings::default();
        let alert = sealpilot_core::live::Alert {
            rule: "daily_limit".into(),
            key: "daily_stop|sse".into(),
            ts: 3_000,
            message: sealpilot_core::live::Message::DailyLimit {
                day_pnl: -160.0,
                limit: 150.0,
            },
        };
        monitor::send(&state, &rules, vec![alert]).await;
        let f3 = next_frame(&mut body).await;
        assert!(f3.contains("\"type\":\"alert\""), "got {f3}");
        assert!(f3.contains("\"daily_limit\""), "got {f3}");

        drop(body);
        assert_eq!(state.monitor.viewer_count(), 0);
    }

    #[tokio::test]
    async fn live_refresh_rate_limit_and_advice_sse_update() {
        let (app, state, _d) = app().await;
        let (st, _, _) = call(&app, "POST", "/api/live/refresh", json!({}), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (_, _, cookie) = call(
            &app,
            "POST",
            "/api/setup",
            json!({"setup_token": "tok", "password": "long enough pw"}),
            None,
        )
        .await;
        let c = cookie.unwrap();
        let (st, v1, _) = call(&app, "POST", "/api/live/refresh", json!({}), Some(&c)).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v1["triggered"], true);
        let (st, v2, _) = call(&app, "POST", "/api/live/refresh", json!({}), Some(&c)).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v2["triggered"], false);

        // Verify updating an alert's advice broadcasts a LiveStreamMsg::Alert with the advice populated.
        let mut rx = state.monitor.subscribe();
        let rules = sealpilot_core::RuleSettings::default();
        let alert = sealpilot_core::live::Alert {
            rule: "daily_limit".into(),
            key: "daily_stop|adv".into(),
            ts: 4_000,
            message: sealpilot_core::live::Message::DailyLimit {
                day_pnl: -160.0,
                limit: 150.0,
            },
        };
        monitor::send(&state, &rules, vec![alert]).await;
        let id: i64 = sqlx::query_scalar("SELECT id FROM alerts WHERE key = 'daily_stop|adv'")
            .fetch_one(&state.db)
            .await
            .unwrap();
        let _ = rx.try_recv(); // initial insert alert
        sqlx::query("UPDATE alerts SET advice = ? WHERE id = ?")
            .bind("Take a short break.")
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        monitor::notify_alert_updated(&state, id).await;
        match rx.try_recv().expect("expected updated alert event") {
            monitor::LiveStreamMsg::Alert { alert } => {
                assert_eq!(alert.id, id);
                assert_eq!(alert.advice.as_deref(), Some("Take a short break."));
            }
            other => panic!("unexpected event: {other:?}"),
        }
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

    /// A stand-in model service speaking the OpenAI protocol: the first request gets a tool call,
    /// later ones an answer. Returns its address and every request body it received.
    async fn fake_model() -> (String, Arc<std::sync::Mutex<Vec<Value>>>) {
        let seen: Arc<std::sync::Mutex<Vec<Value>>> = Default::default();
        let s2 = seen.clone();
        let app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                let seen = s2.clone();
                async move {
                    assert_eq!(headers["authorization"], "Bearer sk-test-KEY");
                    let mut v = seen.lock().unwrap();
                    v.push(body);
                    Json(if v.len() == 1 && v[0].get("tools").is_some() {
                        json!({"choices": [{"finish_reason": "tool_calls", "message": {"role": "assistant", "content": null,
                            "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "trade_stats", "arguments": "{\"inst\":\"BTC\",\"group_by\":\"direction\"}"}}]}}],
                            "usage": {"prompt_tokens": 100, "completion_tokens": 10}})
                    } else {
                        json!({"choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "BTC longs lost 40."}}],
                            "usage": {"prompt_tokens": 120, "completion_tokens": 8}})
                    })
                }
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        // `m<port>.test`: a public name to every check, sent to the local server by the test transport.
        (format!("https://m{}.test/v1", addr.port()), seen)
    }

    #[tokio::test]
    async fn ai_settings_key_and_ask() {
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
        // An account with a private label and one losing BTC trade.
        sqlx::query("INSERT INTO accounts (id, exchange, label, account_kind, secret, created_at) VALUES (1, 'okx', 'MY-PRIVATE-LABEL', 'okx', '', 0)")
            .execute(&state.db).await.unwrap();
        state.plug.labels.refresh(&state.db).await;
        let trip = sealpilot_core::Trip {
            key: "k1".into(),
            inst: "BTC-USDT-SWAP".into(),
            base: "BTC".into(),
            dir: sealpilot_core::Dir::Long,
            opened_ms: 1_700_000_000_000,
            closed_ms: 1_700_000_600_000,
            entry_px: 100.0,
            exit_px: 96.0,
            max_qty: 10.0,
            notional: 1000.0,
            gross: -40.0,
            fee: 0.0,
            funding: 0.0,
            net: -40.0,
            liquidated: false,
            carried: false,
            leverage: Some(10.0),
            facts: None,
        };
        sqlx::query("INSERT INTO trips (account_id, key, source, opened_ms, closed_ms, net, data) VALUES (1, 'k1', 'test', ?, ?, -40, ?)")
            .bind(trip.opened_ms).bind(trip.closed_ms).bind(serde_json::to_string(&trip).unwrap())
            .execute(&state.db).await.unwrap();

        let (st, v, _) = call(&app, "GET", "/api/kernel/llm", json!({}), Some(&c)).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["settings"]["enabled"], false, "off by default");
        assert_eq!(v["key_set"], false);
        let (st, v, _) = call(
            &app,
            "POST",
            "/api/p/ai.chat/ask",
            json!({"messages": [{"role": "user", "content": "hi"}]}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");

        // A note that quotes the account label: the model sees the tag, never the label.
        sqlx::query("INSERT INTO trip_notes (account_id, trip_key, note, tags, plan, updated_at) VALUES (1, 'k1', 'MY-PRIVATE-LABEL chased the move', '[\"chase\"]', 0, 0)")
            .execute(&state.db)
            .await
            .unwrap();
        let (base, seen) = fake_model().await;
        let mut set = json!({"enabled": true, "preset": "custom", "protocol": "openai", "base_url": base,
            "model": "m", "features": {"ask": true}});
        let (st, v, _) = call(
            &app,
            "PUT",
            "/api/kernel/llm",
            json!({"settings": set, "api_key": "sk-test-KEY"}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["key_set"], true);
        assert!(
            !v.to_string().contains("sk-test-KEY"),
            "the key is never returned"
        );
        let stored: String = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'ai_key'")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert!(!stored.contains("sk-test-KEY"), "the key is sealed");

        let (st, v, _) = call(&app, "POST", "/api/p/ai.chat/ask",
            json!({"messages": [{"role": "user", "content": "How do my BTC longs do?"}], "lang": "en"}), Some(&c)).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["text"], "BTC longs lost 40.");
        assert_eq!(v["tools_used"], json!(["trade_stats"]));
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 2);
            let sent = serde_json::to_string(&*seen).unwrap();
            assert!(
                !sent.contains("MY-PRIVATE-LABEL"),
                "account labels never reach the model"
            );
            assert!(sent.contains("Their own tags: chase (1)"), "{sent}");
            let tool_result = seen[1]["messages"].as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap()
                .to_string();
            assert!(
                tool_result.contains("\"long\"") && tool_result.contains("-40"),
                "{tool_result}"
            );
        }
        let (_, v, _) = call(&app, "GET", "/api/kernel/llm", json!({}), Some(&c)).await;
        assert_eq!(v["usage"]["today_requests"], 2);

        // The streaming form reports each lookup, then the answer.
        seen.lock().unwrap().clear();
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/p/ai.chat/ask/stream")
                    .header("content-type", "application/json")
                    .header("cookie", &c)
                    .body(Body::from(
                        json!({"messages": [{"role": "user", "content": "How do my BTC longs do?"}]})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["content-type"], "application/x-ndjson");
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        let events: Vec<Value> = String::from_utf8(bytes.to_vec())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        // This stand-in ignores `stream` and answers with plain JSON: the text still comes as a delta.
        assert_eq!(events.len(), 4, "{events:?}");
        assert_eq!(events[0]["type"], "tool");
        assert_eq!(events[0]["name"], "trade_stats");
        assert_eq!(events[0]["args"]["group_by"], "direction");
        assert_eq!(events[1]["type"], "tool_done");
        assert_eq!(events[1]["count"], 1, "one group: long");
        assert_eq!(events[2]["type"], "delta");
        assert_eq!(events[2]["text"], "BTC longs lost 40.");
        assert_eq!(events[3]["type"], "answer");
        assert_eq!(events[3]["answer"]["text"], "BTC longs lost 40.");
        assert_eq!(seen.lock().unwrap().len(), 2);
        assert_eq!(
            seen.lock().unwrap()[0]["stream"],
            true,
            "the page's chat asks for a stream"
        );

        // Trade review is a separate switch.
        let (st, _, _) = call(
            &app,
            "POST",
            "/api/p/ai.review/review",
            json!({"account": 1, "key": "k1"}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        set["features"]["trade_review"] = json!(true);
        call(
            &app,
            "PUT",
            "/api/kernel/llm",
            json!({"settings": set}),
            Some(&c),
        )
        .await;
        let (st, v, _) = call(
            &app,
            "POST",
            "/api/p/ai.review/review",
            json!({"account": 1, "key": "k1", "lang": "en"}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["text"], "BTC longs lost 40.");
        let (_, v, _) = call(
            &app,
            "GET",
            "/api/p/ai.review/review?account=1&key=k1&lang=en",
            json!({}),
            Some(&c),
        )
        .await;
        assert_eq!(v["text"], "BTC longs lost 40.", "saved");

        // iPhone Health: a token of its own, read leniently, range-checked, one row a day.
        let hook = |auth: Option<String>, body: String| {
            let app = app.clone();
            async move {
                let mut r = Request::builder()
                    .method("POST")
                    .uri("/hook/health")
                    .header("content-type", "application/json");
                if let Some(a) = auth {
                    r = r.header("authorization", a);
                }
                let res = app
                    .oneshot(r.body(Body::from(body)).unwrap())
                    .await
                    .unwrap();
                let st = res.status();
                let b = axum::body::to_bytes(res.into_body(), 1 << 20)
                    .await
                    .unwrap();
                (
                    st,
                    serde_json::from_slice::<Value>(&b).unwrap_or(Value::Null),
                )
            }
        };
        let (st, _) = hook(Some("Bearer sph_x".into()), "{}".into()).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "not set up");
        let (_, v, _) = call(&app, "POST", "/api/health/token", json!({}), Some(&c)).await;
        let token = v["token"].as_str().unwrap().to_string();
        let (st, _) = hook(Some("Bearer sph_wrong".into()), "{}".into()).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (st, _) = hook(None, "{}".into()).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (st, _) = hook(Some(format!("Bearer {token}")), "x".repeat(70_000)).await;
        assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
        let (st, v) = hook(
            Some(format!("Bearer {token}")),
            json!({"sleep": "6 hr 10 min", "hrv": "38 ms", "steps": "8,412"}).to_string(),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["parsed"]["sleep_min"], 370.0);
        // A second send the same day fills in, never doubles.
        let (st, _) = hook(
            Some(format!("Bearer {token}")),
            json!({"resting_hr": 61}).to_string(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let (_, v, _) = call(&app, "GET", "/api/health/days", json!({}), Some(&c)).await;
        assert_eq!(v["days"].as_array().unwrap().len(), 1, "{v}");
        assert_eq!(v["days"][0]["sleep_min"], 370.0);
        assert_eq!(v["days"][0]["resting_hr"], 61.0);
        assert_eq!(v["days"][0]["steps"], 8412.0);
        let (st, v) = hook(
            Some(format!("Bearer {token}")),
            json!({"sleep": "40 hr"}).to_string(),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");

        // State check-in, and the calm-down chat behind its own switch.
        let (st, v, _) = call(
            &app,
            "PUT",
            "/api/p/ai.mind/checkin",
            json!({"mood": 2, "sleep": 1, "stress": 5, "tags": ["tired", " tired "], "note": "MY-PRIVATE-LABEL is down again"}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["tags"], json!(["tired"]));
        let (st, v, _) = call(
            &app,
            "PUT",
            "/api/p/ai.mind/checkin",
            json!({"mood": 9, "sleep": 1, "stress": 1}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
        let (_, v, _) = call(&app, "GET", "/api/p/ai.mind/mind", json!({}), Some(&c)).await;
        assert_eq!(v["today"]["mood"], 2, "{v}");
        let calm =
            json!({"messages": [{"role": "user", "content": "I keep losing"}], "mode": "calm"});
        let (st, _, _) = call(&app, "POST", "/api/p/ai.mind/ask", calm.clone(), Some(&c)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "off until switched on");
        set["features"]["mind"] = json!(true);
        call(
            &app,
            "PUT",
            "/api/kernel/llm",
            json!({"settings": set}),
            Some(&c),
        )
        .await;
        seen.lock().unwrap().clear();
        let (st, v, _) = call(&app, "POST", "/api/p/ai.mind/ask", calm, Some(&c)).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        {
            let sent = serde_json::to_string(&*seen.lock().unwrap()).unwrap();
            assert!(
                sent.contains("calm-down coach") && sent.contains("12356"),
                "{sent}"
            );
            assert!(
                sent.contains("\\\"sleep\\\":1") || sent.contains("\"sleep\":1"),
                "{sent}"
            );
            assert!(
                !sent.contains("MY-PRIVATE-LABEL"),
                "labels stay out of check-in notes"
            );
            assert!(
                sent.contains("health_today") && sent.contains("370"),
                "today's sleep reaches the coach"
            );
        }

        // The saved key is never sent to another address.
        set["base_url"] = json!("https://elsewhere.example/v1");
        let (st, v, _) = call(
            &app,
            "PUT",
            "/api/kernel/llm",
            json!({"settings": set}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
        let (st, v, _) = call(
            &app,
            "POST",
            "/api/kernel/llm/test",
            json!({"settings": set}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
        assert!(v["error"].as_str().unwrap().contains("another address"));

        // The daily limit stops further requests.
        set["base_url"] = json!(base);
        set["daily_limit"] = json!(3);
        call(
            &app,
            "PUT",
            "/api/kernel/llm",
            json!({"settings": set}),
            Some(&c),
        )
        .await;
        let (st, v, _) = call(
            &app,
            "POST",
            "/api/p/ai.chat/ask",
            json!({"messages": [{"role": "user", "content": "again"}]}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "{v}");
    }

    async fn rpc(app: &Router, uri: &str, auth: Option<&str>, body: Value) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        if let Some(a) = auth {
            req = req.header("authorization", format!("Bearer {a}"));
        }
        let res = app
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let st = res.status();
        let b = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        (st, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn mcp_connector() {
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
        sqlx::query("INSERT INTO accounts (id, exchange, label, account_kind, secret, created_at) VALUES (1, 'okx', 'MY-PRIVATE-LABEL', 'okx', '', 0)")
            .execute(&state.db).await.unwrap();
        state.plug.labels.refresh(&state.db).await;
        let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}});
        // Off by default.
        let (st, _) = rpc(&app, "/mcp", Some("x"), init.clone()).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        let (st, v, _) = call(
            &app,
            "POST",
            "/api/p/mcp.server/rpc/set_enabled",
            json!({"enabled": true}),
            Some(&c),
        )
        .await;
        assert_eq!(
            (st, v["token_set"].as_bool()),
            (StatusCode::OK, Some(false))
        );
        let (st, _) = rpc(&app, "/mcp", Some("x"), init.clone()).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "no token yet");
        let (_, v, _) = call(
            &app,
            "POST",
            "/api/p/mcp.server/rpc/new_token",
            json!({}),
            Some(&c),
        )
        .await;
        let token = v["token"].as_str().unwrap().to_string();
        assert!(token.starts_with("spm_"));
        let stored: String = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'mcp'")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert!(!stored.contains(&token[4..]), "only a hash is stored");
        let (_, v, _) = call(
            &app,
            "POST",
            "/api/p/mcp.server/rpc/settings",
            json!({}),
            Some(&c),
        )
        .await;
        assert!(v.get("token").is_none());

        let (st, _) = rpc(&app, "/mcp", Some("spm_wrong"), init.clone()).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (st, v) = rpc(&app, "/mcp", Some(&token), init.clone()).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(v["result"]["serverInfo"]["name"], "sealpilot");
        let (st, _) = rpc(
            &app,
            "/mcp",
            Some(&token),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        )
        .await;
        assert_eq!(st, StatusCode::ACCEPTED);
        let (st, v) = rpc(
            &app,
            &format!("/mcp/{token}"),
            None,
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let names: Vec<&str> = v["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(
            names.contains(&"overview") && names.contains(&"trade_stats"),
            "{names:?}"
        );
        let (_, v) = rpc(&app, "/mcp", Some(&token),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "overview", "arguments": {}}})).await;
        assert_eq!(v["result"]["isError"], false, "{v}");
        let text = v["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("\"okx\"") && !text.contains("MY-PRIVATE-LABEL"),
            "{text}"
        );
        let (_, v) = rpc(&app, "/mcp", Some(&token),
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "trade_stats", "arguments": {"from": "bad"}}})).await;
        assert_eq!(v["result"]["isError"], true);
        // Browser requests are refused.
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("authorization", format!("Bearer {token}"))
                    .header("origin", "https://evil.example")
                    .header("content-type", "application/json")
                    .body(Body::from(init.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        let (_, v, _) = call(
            &app,
            "POST",
            "/api/p/mcp.server/rpc/settings",
            json!({}),
            Some(&c),
        )
        .await;
        assert_eq!(v["calls_30_days"], 2);
        let (_, v, _) = call(&app, "GET", "/api/kernel/llm", json!({}), Some(&c)).await;
        assert_eq!(
            v["usage"]["today_requests"], 0,
            "MCP calls are not model requests"
        );
        // Revoking the token locks it out.
        call(
            &app,
            "POST",
            "/api/p/mcp.server/rpc/delete_token",
            json!({}),
            Some(&c),
        )
        .await;
        let (st, _) = rpc(&app, "/mcp", Some(&token), init).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }

    /// A stand-in OpenAI-protocol model that always answers `answer`; returns its address and the bodies.
    async fn scripted_model(answer: String) -> (String, Arc<std::sync::Mutex<Vec<Value>>>) {
        let seen: Arc<std::sync::Mutex<Vec<Value>>> = Default::default();
        let s2 = seen.clone();
        let app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |Json(body): Json<Value>| {
                let seen = s2.clone();
                let answer = answer.clone();
                async move {
                    seen.lock().unwrap().push(body);
                    Json(json!({"choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": answer}}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 5}}))
                }
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (format!("https://m{}.test/v1", addr.port()), seen)
    }

    async fn wait_for(
        mut f: impl FnMut() -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>>,
    ) -> bool {
        for _ in 0..200 {
            if f().await {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        false
    }

    /// Every AI plugin goes through the kernel: none of them lets an account label reach the model.
    #[tokio::test]
    async fn ai_plugins_never_send_labels() {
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
        sqlx::query("INSERT INTO accounts (id, exchange, label, account_kind, secret, created_at) VALUES (1, 'okx', 'MY-PRIVATE-LABEL', 'okx', '', 0)")
            .execute(&state.db).await.unwrap();
        state.plug.labels.refresh(&state.db).await;
        // 24 losing BTC longs and 24 winning ETH shorts over the last weeks; notes that quote the label.
        let now = now_ms();
        for i in 0..48i64 {
            let btc = i % 2 == 0;
            let opened = now - (i + 1) * 6 * 3_600_000;
            let net = if btc { -50.0 } else { 30.0 };
            let trip = sealpilot_core::Trip {
                key: format!("k{i}"),
                inst: if btc {
                    "BTC-USDT-SWAP"
                } else {
                    "ETH-USDT-SWAP"
                }
                .into(),
                base: if btc { "BTC" } else { "ETH" }.into(),
                dir: if btc {
                    sealpilot_core::Dir::Long
                } else {
                    sealpilot_core::Dir::Short
                },
                opened_ms: opened,
                closed_ms: opened + 3_600_000,
                entry_px: 100.0,
                exit_px: if btc { 95.0 } else { 97.0 },
                max_qty: 10.0,
                notional: 1000.0,
                gross: net,
                fee: 0.0,
                funding: 0.0,
                net,
                liquidated: false,
                carried: false,
                leverage: Some(10.0),
                facts: None,
            };
            sqlx::query("INSERT INTO trips (account_id, key, source, opened_ms, closed_ms, net, data) VALUES (1, ?, 'test', ?, ?, ?, ?)")
                .bind(&trip.key).bind(trip.opened_ms).bind(trip.closed_ms).bind(net).bind(serde_json::to_string(&trip).unwrap())
                .execute(&state.db).await.unwrap();
            sqlx::query("INSERT INTO trip_notes (account_id, trip_key, note, tags, plan, updated_at) VALUES (1, ?, 'MY-PRIVATE-LABEL again', '[\"fomo\"]', 0, 0)")
                .bind(&trip.key).execute(&state.db).await.unwrap();
        }
        // k0's note again, written through journal.notes (its old address), and a plan through journal.plans: the
        // AI features read both through the kernel's facade, which masks the label.
        let (st, v, _) = call(
            &app,
            "PUT",
            "/api/trade/notes",
            json!({"account_id": 1, "key": "k0", "note": "MY-PRIVATE-LABEL again, through the plugin", "tags": ["fomo"], "plan": false, "stop": 104.0}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let (st, v, _) = call(
            &app,
            "PUT",
            "/api/plans",
            json!({"account_id": 1, "inst": "BTC-USDT-SWAP", "base": "BTC", "dir": "long", "opened_ms": now - 6 * 3_600_000,
                "reason": "MY-PRIVATE-LABEL range low", "stop": 96.0}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let answer = json!({"summary": "Tighter loss cap.", "changes": [{"field": "max_loss_usd", "value": 40, "reason": "losses run long"}]}).to_string();
        let (base, seen) = scripted_model(answer).await;
        let set = json!({"enabled": true, "preset": "custom", "protocol": "openai", "base_url": base, "model": "m",
            "features": {"ask": true, "trade_review": true, "daily_note": true, "weekly_review": true, "alert_advice": true,
                "rule_coach": true, "precedent": true, "mind": true}});
        let (st, v, _) = call(
            &app,
            "PUT",
            "/api/kernel/llm",
            json!({"settings": set, "api_key": "sk-test-KEY"}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");

        // ai.coach: a checked proposal; nothing is written until the owner applies it.
        let (st, v, _) = call(
            &app,
            "POST",
            "/api/p/ai.coach/suggest",
            json!({"lang": "en"}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["changes"][0]["field"], "max_loss_usd", "{v}");
        let (_, r, _) = call(&app, "GET", "/api/settings/rules", json!({}), Some(&c)).await;
        assert_ne!(r["max_loss_usd"], 40.0);
        let (st, v, _) = call(
            &app,
            "POST",
            "/api/p/ai.coach/apply",
            json!({"changes": [{"field": "max_loss_usd", "to": 40}]}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let (_, r, _) = call(&app, "GET", "/api/settings/rules", json!({}), Some(&c)).await;
        assert_eq!(r["max_loss_usd"], 40.0);
        let (st, _, _) = call(
            &app,
            "POST",
            "/api/p/ai.coach/apply",
            json!({"changes": [{"field": "max_loss_usd", "to": -5}]}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "values are checked again");

        // ai.weekly and ai.daily.
        let (st, v, _) = call(
            &app,
            "POST",
            "/api/p/ai.weekly/weekly",
            json!({"send": false}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert!(
            v["title"].as_str().unwrap().contains("weekly review"),
            "{v}"
        );
        assert!(plug::daily_note(&state, now).await.is_some());

        // ai.alert-advice: on rule.broken, advice is written onto the stored alert.
        let msg = json!({"account": "MY-PRIVATE-LABEL", "inst": "BTC-USDT-SWAP"});
        sqlx::query("INSERT INTO alerts (ts, rule, key, message, text) VALUES (?, 'no_stop', 'no_stop|1|BTC', ?, 'MY-PRIVATE-LABEL: BTC has no stop')")
            .bind(now_ms()).bind(msg.to_string()).execute(&state.db).await.unwrap();
        state
            .kernel
            .emit(sealpilot_kernel::events::RuleBroken {
                account: 1,
                key: None,
                rule_id: "no_stop".into(),
                severity: sealpilot_kernel::events::Severity::Warn,
                message: "[account]: BTC has no stop".into(),
                alert_key: None,
                ts: None,
                detail: None,
                msg_key: None,
                params: None,
                test: false,
            })
            .await
            .unwrap();
        let db = state.db.clone();
        assert!(
            wait_for(|| {
                let db = db.clone();
                Box::pin(async move {
                    sqlx::query_scalar::<_, Option<String>>("SELECT advice FROM alerts LIMIT 1")
                        .fetch_one(&db)
                        .await
                        .ok()
                        .flatten()
                        .is_some()
                })
            })
            .await,
            "advice written"
        );

        // ai.precedent: a fresh BTC long, like the losing ones, is judged once and gets a note.
        let opened = now_ms() - 60_000;
        state
            .kernel
            .emit(sealpilot_kernel::events::TradeOpened {
                account: 1,
                key: format!("1|BTC-USDT-SWAP|long|{opened}"),
                base: "BTC".into(),
                dir: sealpilot_kernel::events::Dir::Long,
                opened_ms: opened,
                entry_px: 100.0,
                qty: 10.0,
                notional: 1000.0,
                leverage: Some(10.0),
                first_seen_ms: None,
            })
            .await
            .unwrap();
        let db = state.db.clone();
        assert!(
            wait_for(|| {
                let db = db.clone();
                Box::pin(async move {
                    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM ai_precedents")
                        .fetch_one(&db)
                        .await
                        .unwrap_or(0)
                        == 1
                })
            })
            .await,
            "opening judged"
        );
        let (_, v, _) = call(
            &app,
            "GET",
            "/api/p/ai.precedent/precedents",
            json!({}),
            Some(&c),
        )
        .await;
        assert_eq!(v["items"].as_array().unwrap().len(), 1, "{v}");
        assert_eq!(v["items"][0]["result"]["bad"], true, "{v}");
        let db = state.db.clone();
        assert!(
            wait_for(|| {
                let db = db.clone();
                Box::pin(async move {
                    sqlx::query_scalar::<_, i64>("SELECT sent FROM ai_precedents")
                        .fetch_one(&db)
                        .await
                        .unwrap_or(0)
                        == 1
                })
            })
            .await,
            "precedent note sent"
        );

        // Review and the calm-down chat, for completeness.
        let (st, v, _) = call(
            &app,
            "POST",
            "/api/p/ai.review/review",
            json!({"account": 1, "key": "k0", "lang": "en"}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let (st, v, _) = call(
            &app,
            "POST",
            "/api/p/ai.mind/ask",
            json!({"messages": [{"role": "user", "content": "MY-PRIVATE-LABEL is killing me"}]}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");

        let sent = serde_json::to_string(&*seen.lock().unwrap()).unwrap();
        assert!(
            seen.lock().unwrap().len() >= 7,
            "{}",
            seen.lock().unwrap().len()
        );
        assert!(
            !sent.contains("MY-PRIVATE-LABEL"),
            "a label reached the model"
        );
        assert!(
            sent.contains("[account] again, through the plugin"),
            "the notes reach the models through journal.notes, masked"
        );
        assert!(
            !sent.contains("sk-test-KEY"),
            "the key is never in a prompt"
        );
        // Usage is recorded under each feature's name.
        let features: Vec<String> =
            sqlx::query_scalar("SELECT DISTINCT feature FROM ai_usage ORDER BY feature")
                .fetch_all(&state.db)
                .await
                .unwrap();
        for f in [
            "alert_advice",
            "daily_note",
            "mind",
            "precedent",
            "rule_coach",
            "trade_review",
            "weekly_review",
        ] {
            assert!(features.iter().any(|x| x == f), "{f} in {features:?}");
        }
    }

    /// Turning a feature plugin off takes its routes and its browser part away; on brings them back.
    #[tokio::test]
    async fn ai_chat_hot_toggle() {
        let (app, _state, _d) = app().await;
        let (_, _, cookie) = call(
            &app,
            "POST",
            "/api/setup",
            json!({"setup_token": "tok", "password": "long enough pw"}),
            None,
        )
        .await;
        let c = cookie.unwrap();
        let ask = json!({"messages": [{"role": "user", "content": "hi"}]});
        let listed = |v: &Value| {
            v["plugins"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["manifest"]["id"] == "ai.chat")
        };
        let bundle_built = std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../web/dist/plugins/ai.chat/client.js"
        ))
        .exists();
        let (st, _, _) = call(&app, "POST", "/api/p/ai.chat/ask", ask.clone(), Some(&c)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "mounted; AI is off");
        let (_, v, _) = call(
            &app,
            "GET",
            "/api/kernel/client-plugins",
            json!({}),
            Some(&c),
        )
        .await;
        assert_eq!(listed(&v), bundle_built);

        let (st, _, _) = call(
            &app,
            "POST",
            "/api/kernel/plugins/ai.chat/disable",
            json!({}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let (st, _, _) = call(&app, "POST", "/api/p/ai.chat/ask", ask.clone(), Some(&c)).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "routes gone");
        let (st, _, _) = call(
            &app,
            "POST",
            "/api/p/ai.chat/rpc/feature",
            json!({}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        let (_, v, _) = call(
            &app,
            "GET",
            "/api/kernel/client-plugins",
            json!({}),
            Some(&c),
        )
        .await;
        assert!(!listed(&v), "the tab goes with it");

        let (st, _, _) = call(
            &app,
            "POST",
            "/api/kernel/plugins/ai.chat/enable",
            json!({}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let (st, _, _) = call(&app, "POST", "/api/p/ai.chat/ask", ask, Some(&c)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "back");
        let (st, v, _) = call(
            &app,
            "POST",
            "/api/p/ai.chat/rpc/feature",
            json!({}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["on"], false);
        let (_, v, _) = call(
            &app,
            "GET",
            "/api/kernel/client-plugins",
            json!({}),
            Some(&c),
        )
        .await;
        assert_eq!(listed(&v), bundle_built);
    }

    /// The journal plugins hot-toggle: off hides their routes (old and new addresses), the AI facade and the
    /// report line read as empty, and the rows stay; on brings the same data back.
    #[tokio::test]
    async fn journal_plugins_hot_toggle() {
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
        sqlx::query("INSERT INTO accounts (id, exchange, label, account_kind, secret, created_at) VALUES (1, 'okx', 'x', 'okx', '', 0)")
            .execute(&state.db).await.unwrap();
        let note = json!({"account_id": 1, "key": "t1", "note": "chased", "tags": ["fomo"], "plan": false});
        let (st, _, _) = call(&app, "PUT", "/api/p/journal.notes/notes", note, Some(&c)).await;
        assert_eq!(st, StatusCode::OK);
        let plan = json!({"account_id": 1, "inst": "BTC-USDT-SWAP", "base": "BTC", "dir": "long", "opened_ms": 5, "reason": "range low"});
        let (st, _, _) = call(&app, "PUT", "/api/p/journal.plans/plans", plan, Some(&c)).await;
        assert_eq!(st, StatusCode::OK);
        let today = vec![(1, "t1".to_string()), (1, "t2".to_string())];
        assert!(journal::report_line(&state, &today, "en").await.is_some());
        // Unauthenticated callers get nothing through the old address.
        let (st, _, _) = call(&app, "GET", "/api/trade/notes", json!({}), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        for id in ["journal.notes", "journal.plans"] {
            let (st, v, _) = call(
                &app,
                "POST",
                &format!("/api/kernel/plugins/{id}/disable"),
                json!({}),
                Some(&c),
            )
            .await;
            assert_eq!(st, StatusCode::OK, "{v}");
        }
        for path in [
            "/api/trade/notes",
            "/api/journal/tags",
            "/api/plans",
            "/api/p/journal.notes/notes",
        ] {
            let (st, _, _) = call(&app, "GET", path, json!({}), Some(&c)).await;
            assert_eq!(st, StatusCode::NOT_FOUND, "{path}");
        }
        assert!(journal::report_line(&state, &today, "en").await.is_none());
        let (_, v, _) = call(
            &app,
            "GET",
            "/api/kernel/client-plugins",
            json!({}),
            Some(&c),
        )
        .await;
        assert!(
            !v.to_string().contains("journal.notes"),
            "the browser part goes too: {v}"
        );
        let rows: i64 = sqlx::query_scalar(
            "SELECT (SELECT COUNT(*) FROM trip_notes) + (SELECT COUNT(*) FROM position_plans)",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(rows, 2, "the data stays");

        for id in ["journal.notes", "journal.plans"] {
            let (st, v, _) = call(
                &app,
                "POST",
                &format!("/api/kernel/plugins/{id}/enable"),
                json!({}),
                Some(&c),
            )
            .await;
            assert_eq!(st, StatusCode::OK, "{v}");
        }
        state.kernel.settle().await;
        let (_, v, _) = call(&app, "GET", "/api/trade/notes", json!({}), Some(&c)).await;
        assert_eq!(v[0]["note"], "chased");
        let (_, v, _) = call(&app, "GET", "/api/plans", json!({}), Some(&c)).await;
        assert_eq!(v[0]["reason"], "range low");
        assert!(journal::report_line(&state, &today, "en").await.is_some());
    }

    #[tokio::test]
    async fn trade_notes_and_tags() {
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
        let note = json!({"account_id": 1, "key": "t1", "note": "chased", "tags": ["fomo"], "plan": false});
        let (st, _, _) = call(&app, "PUT", "/api/trade/notes", note.clone(), Some(&c)).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "no such account");
        sqlx::query("INSERT INTO accounts (id, exchange, label, account_kind, secret, created_at) VALUES (1, 'okx', 'x', 'okx', '', 0)")
            .execute(&state.db).await.unwrap();
        let (st, v, _) = call(&app, "PUT", "/api/trade/notes", note, Some(&c)).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["plan"], false);
        let (_, v, _) = call(
            &app,
            "PUT",
            "/api/journal/tags",
            json!({"tags": ["my  setup", "my setup"], "hidden_presets": []}),
            Some(&c),
        )
        .await;
        assert_eq!(v["tags"], json!(["my setup"]));
        call(
            &app,
            "PUT",
            "/api/trade/notes",
            json!({"account_id": 1, "key": "t2", "tags": ["my setup", "fomo"]}),
            Some(&c),
        )
        .await;
        let (st, v, _) = call(
            &app,
            "POST",
            "/api/journal/tags/rename",
            json!({"from": "my setup", "to": "range fade"}),
            Some(&c),
        )
        .await;
        assert_eq!((st, &v["tags"]), (StatusCode::OK, &json!(["range fade"])));
        let (_, v, _) = call(&app, "GET", "/api/trade/notes", json!({}), Some(&c)).await;
        let t2 = v
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["key"] == "t2")
            .unwrap();
        assert_eq!(t2["tags"], json!(["range fade", "fomo"]));
        // A planned stop alone keeps a note; a stop at or below zero is refused.
        let (st, _, _) = call(
            &app,
            "PUT",
            "/api/trade/notes",
            json!({"account_id": 1, "key": "t3", "stop": -1.0}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (_, v, _) = call(
            &app,
            "PUT",
            "/api/trade/notes",
            json!({"account_id": 1, "key": "t3", "stop": 95.5}),
            Some(&c),
        )
        .await;
        assert_eq!(v["stop"], 95.5);
        call(
            &app,
            "PUT",
            "/api/trade/notes",
            json!({"account_id": 1, "key": "t3"}),
            Some(&c),
        )
        .await;
        // Clearing everything removes the note.
        call(
            &app,
            "PUT",
            "/api/trade/notes",
            json!({"account_id": 1, "key": "t1", "note": "  "}),
            Some(&c),
        )
        .await;
        let (_, v, _) = call(&app, "GET", "/api/trade/notes", json!({}), Some(&c)).await;
        assert_eq!(v.as_array().unwrap().len(), 1);
        // The daily report counts today's trades with nothing written (t2 has tags, t9 has nothing).
        let today = vec![(1, "t2".to_string()), (1, "t9".to_string())];
        let line = journal::report_line(&state, &today, "zh").await.unwrap();
        assert!(line.contains("2 笔") && line.contains("1 笔"), "{line}");
        assert!(journal::report_line(&state, &today[..1], "en")
            .await
            .is_none());
        // The stop the monitor saw on a watched position.
        sqlx::query("INSERT INTO accounts (id, exchange, label, account_kind, secret, created_at) VALUES (2, 'okx', 'y', 'okx', '', 0)")
            .execute(&state.db).await.unwrap();
        // (sealpilot.trial records it from `live.pass@1`; seeded here as it writes it.)
        sqlx::query("INSERT INTO trip_stop_cover (account_id, inst, base, dir, opened_ms, first_seen, first_full_ms, closed_ms, first_stop_px) VALUES (2, 'BTC-USDT-SWAP', 'BTC', 'long', 1, 1, NULL, 9, 95.0)")
            .execute(&state.db).await.unwrap();
        let (_, v, _) = call(
            &app,
            "GET",
            "/api/trade/observed-stops",
            json!({}),
            Some(&c),
        )
        .await;
        assert_eq!(v[0]["stop_px"], 95.0);
        assert_eq!(v[0]["dir"], "long");
        // A plan written while the position is open; an empty one is removed.
        let plan = json!({"account_id": 1, "inst": "BTC-USDT-SWAP", "base": "BTC", "dir": "long", "opened_ms": 5, "reason": "range low", "stop": 95.0, "target": 120.0});
        let (st, v, _) = call(&app, "PUT", "/api/plans", plan, Some(&c)).await;
        assert_eq!((st, &v["stop"]), (StatusCode::OK, &json!(95.0)));
        let (st, _, _) = call(
            &app,
            "PUT",
            "/api/plans",
            json!({"account_id": 1, "base": "BTC", "dir": "up", "opened_ms": 5}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (_, v, _) = call(&app, "GET", "/api/plans", json!({}), Some(&c)).await;
        assert_eq!(v[0]["reason"], "range low");
        call(
            &app,
            "PUT",
            "/api/plans",
            json!({"account_id": 1, "base": "BTC", "dir": "long", "opened_ms": 5, "reason": " "}),
            Some(&c),
        )
        .await;
        let (_, v, _) = call(&app, "GET", "/api/plans", json!({}), Some(&c)).await;
        assert_eq!(v.as_array().unwrap().len(), 0);
        // The app's address: only an https origin is kept.
        let (_, v, _) = call(
            &app,
            "PUT",
            "/api/settings/app-url",
            json!({"url": "http://evil.example"}),
            Some(&c),
        )
        .await;
        assert_eq!(v["kept"], false);
        call(
            &app,
            "PUT",
            "/api/settings/app-url",
            json!({"url": "https://my.example.org/"}),
            Some(&c),
        )
        .await;
        assert_eq!(
            journal::app_url(&state).await.as_deref(),
            Some("https://my.example.org")
        );
        // Deleting the account deletes its notes.
        sqlx::query("DELETE FROM accounts WHERE id = 1")
            .execute(&state.db)
            .await
            .unwrap();
        let (_, v, _) = call(&app, "GET", "/api/trade/notes", json!({}), Some(&c)).await;
        assert_eq!(v.as_array().unwrap().len(), 0);
    }

    /// Sends `GET path` on a fresh connection; returns the status line, or None if the connection was dropped.
    async fn raw_get(addr: std::net::SocketAddr, path: &str) -> Option<String> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut c = tokio::net::TcpStream::connect(addr).await.ok()?;
        c.write_all(
            format!("GET {path} HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .ok()?;
        let mut buf = Vec::new();
        c.read_to_end(&mut buf).await.ok()?;
        let text = String::from_utf8_lossy(&buf).to_string();
        text.lines()
            .next()
            .map(str::to_string)
            .filter(|l| !l.is_empty())
    }

    async fn serve_test(
        grace: std::time::Duration,
    ) -> (
        std::net::SocketAddr,
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<std::io::Result<()>>,
    ) {
        let app = Router::new()
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    "done"
                }),
            )
            .route(
                "/stuck",
                get(|| async {
                    tokio::time::sleep(std::time::Duration::from_secs(600)).await;
                    "never"
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(serve_until_stopped(
            listener,
            app,
            async move {
                let _ = rx.await;
            },
            grace,
        ));
        (addr, tx, task)
    }

    #[tokio::test]
    async fn a_request_in_flight_at_sigterm_finishes() {
        let (addr, stop_tx, server) = serve_test(std::time::Duration::from_secs(5)).await;
        let req = tokio::spawn(raw_get(addr, "/slow"));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let t = Instant::now();
        stop_tx.send(()).unwrap();
        let status = req.await.unwrap();
        assert_eq!(status.as_deref(), Some("HTTP/1.1 200 OK"));
        server.await.unwrap().unwrap();
        // It returned when the request was done, not at the end of the grace.
        assert!(
            t.elapsed() < std::time::Duration::from_secs(3),
            "{:?}",
            t.elapsed()
        );
    }

    #[tokio::test]
    async fn a_stuck_request_does_not_hold_the_shutdown_past_the_grace() {
        let grace = std::time::Duration::from_millis(300);
        let (addr, stop_tx, server) = serve_test(grace).await;
        let req = tokio::spawn(raw_get(addr, "/stuck"));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let t = Instant::now();
        stop_tx.send(()).unwrap();
        server.await.unwrap().unwrap();
        let took = t.elapsed();
        assert!(
            took >= grace && took < std::time::Duration::from_secs(3),
            "{took:?}"
        );
        req.abort();
    }

    #[tokio::test]
    async fn stop_checkpoints_and_closes_the_database() {
        let (_app, state, dir) = app().await;
        sqlx::query("INSERT INTO settings (key, value) VALUES ('stop_test', '1')")
            .execute(&state.db)
            .await
            .unwrap();
        stop(&state).await;
        assert!(state.db.is_closed());
        // Everything is in t.db itself: the WAL is empty (the kernel's pool may still hold it open).
        let wal = std::fs::metadata(dir.path().join("t.db-wal")).map_or(0, |m| m.len());
        assert_eq!(wal, 0);
        let db = open_db(&dir.path().join("t.db")).await.unwrap();
        let v: String = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'stop_test'")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(v, "1");
    }
}
