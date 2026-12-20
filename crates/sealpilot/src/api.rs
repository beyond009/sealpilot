//! Accounts, rule settings and notification channels. Stored secrets are never returned.

use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use sealpilot_core::RuleSettings;
use sealpilot_exchange::{Credentials, Exchange};
use sealpilot_kernel::exchange::{
    AdapterError, ExchangeAccount, ExchangeAdapter, HistorySync, KeyCheck,
};
use sealpilot_notify::ChannelConfig;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

// ---------- accounts ----------

#[derive(sqlx::FromRow)]
struct AccountRow {
    id: i64,
    exchange: String,
    label: String,
    account_kind: String,
    ip_restricted: Option<i64>,
    created_at: i64,
    last_sync_at: Option<i64>,
    sync_error: Option<String>,
    trades: i64,
    key_state: String,
    key_checked_at: Option<i64>,
    key_problems: Option<String>,
    key_error: Option<String>,
    key_error_at: Option<i64>,
}

/// The accounts, without secrets. `key_check` (the last re-check of the key's permissions, see `keycheck`) is
/// present once a re-check has run.
pub async fn list_accounts(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Result<Json<Value>, ApiError> {
    let rows: Vec<AccountRow> =
        sqlx::query_as("SELECT id, exchange, label, account_kind, ip_restricted, created_at, last_sync_at, sync_error,
                (SELECT COUNT(*) FROM trips t WHERE t.account_id = accounts.id) AS trades,
                key_state, key_checked_at, key_problems, key_error, key_error_at
                FROM accounts ORDER BY id")
            .fetch_all(&s.db)
            .await?;
    let sync = s.kernel.service::<dyn HistorySync>();
    let running = |id: i64| sync.as_ref().map(|h| h.running(id)).unwrap_or_default();
    Ok(Json(json!(rows
        .into_iter()
        .filter(|r| r.account_kind != "pending")
        .map(|r| {
            let mut v = json!({
                "id": r.id, "exchange": r.exchange, "label": r.label, "account_kind": r.account_kind,
                "ip_restricted": r.ip_restricted.map(|v| v != 0), "created_at": r.created_at,
                "last_sync_at": r.last_sync_at, "sync_error": r.sync_error, "trades": r.trades,
                "syncing": running(r.id).0,
                "history_running": running(r.id).1,
            });
            // Kinds without history (one list, in sync.history) say so: the app offers "sync now" for the rest.
            if !sealpilot_plugin_sync_history::SYNCED_KINDS.contains(&r.account_kind.as_str()) {
                v["no_sync"] = json!(true);
            }
            if let Some(k) = crate::keycheck::api_view(
                &r.key_state,
                r.key_checked_at,
                r.key_problems.as_deref(),
                r.key_error.as_deref(),
                r.key_error_at,
            ) {
                v["key_check"] = k;
            }
            v
        })
        .collect::<Vec<_>>())))
}

/// `POST /api/accounts/{id}/key-check`: re-checks the key's permissions now (after any check in progress).
/// Answers the outcome and the stored check; an exchange that does not answer is not an error.
pub async fn key_check_now(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let outcome = crate::keycheck::check_now(&s, id).await.map_err(|e| {
        tracing::warn!("key check: account {id}: {e}");
        ApiError::internal()
    })?;
    if let crate::keycheck::Outcome::Skipped { reason } = &outcome {
        return Err(match reason.as_str() {
            "no_account" => ApiError::new(StatusCode::NOT_FOUND, "no such account"),
            _ => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "the exchange's plugin is off; turn it on under Plugins",
            ),
        });
    }
    type K = (
        String,
        Option<i64>,
        Option<String>,
        Option<String>,
        Option<i64>,
    );
    let (st, at, problems, error, error_at): K = sqlx::query_as(
        "SELECT key_state, key_checked_at, key_problems, key_error, key_error_at FROM accounts WHERE id = ?",
    )
    .bind(id)
    .fetch_one(&s.db)
    .await?;
    Ok(Json(json!({
        "outcome": outcome,
        "key_check": crate::keycheck::api_view(&st, at, problems.as_deref(), error.as_deref(), error_at),
    })))
}

#[derive(Deserialize)]
pub struct NewAccount {
    exchange: String,
    label: String,
    key: String,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    passphrase: Option<String>,
    /// Kraken only: the kraken.com key for the Unified WebSocket (optional).
    #[serde(default)]
    ws_key: Option<String>,
    #[serde(default)]
    ws_secret: Option<String>,
}

pub async fn add_account(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<NewAccount>,
) -> Result<Json<Value>, ApiError> {
    let ex = Exchange::parse(&b.exchange)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, Exchange::must_be()))?;
    let label = b.label.trim();
    if label.is_empty() || label.chars().count() > 40 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "label: 1 to 40 characters",
        ));
    }
    let creds = Credentials {
        key: b.key.trim().to_string(),
        secret: b.secret.trim().to_string(),
        passphrase: b
            .passphrase
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty()),
        ws_key: b
            .ws_key
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty()),
        ws_secret: b
            .ws_secret
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty()),
    };
    let (id, check) = store_account(&s, ex, label, creds).await?;
    s.plug.labels.refresh(&s.db).await;
    if let Some(h) = s.kernel.service::<dyn HistorySync>() {
        h.spawn_sync(id);
    }
    crate::monitor::kick(&s);
    Ok(Json(json!({
        "id": id, "account_kind": check.account_kind, "ip_restricted": check.ip_restricted,
        "warning": (check.ip_restricted == Some(false)).then_some("bind this key to the server's IP on the exchange"),
    })))
}

/// Check that a key is read-only, then store it sealed. Shared by the web API and the `add-account` command.
pub async fn store_account(
    s: &AppState,
    ex: Exchange,
    label: &str,
    mut creds: Credentials,
) -> Result<(i64, KeyCheck), ApiError> {
    if ex == Exchange::Hyperliquid {
        // An address, not a key: nothing secret is stored and nothing can trade with it.
        creds.key =
            sealpilot_exchange::hyperliquid::normalize_address(&creds.key).ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "a Hyperliquid address is 0x followed by 40 hex digits",
                )
            })?;
        creds.secret.clear();
        creds.passphrase = None;
    } else if creds.key.trim().is_empty() || creds.secret.trim().is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "key and secret are required",
        ));
    }
    if ex.needs_passphrase() && creds.passphrase.as_deref().unwrap_or("").is_empty() {
        return Err(ApiError::with_details(
            StatusCode::BAD_REQUEST,
            "only read-only keys are accepted",
            json!([match ex {
                Exchange::Okx => "OKX keys need the passphrase",
                Exchange::Tastytrade => "tastytrade needs the grant's refresh token",
                _ => "Bitget keys need the passphrase",
            }]),
        ));
    }
    if !ex.needs_passphrase() {
        creds.passphrase = None;
    }
    if ex != Exchange::Kraken {
        creds.ws_key = None;
        creds.ws_secret = None;
    } else if creds.ws_key.is_some() != creds.ws_secret.is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "the WebSocket key needs both its key and its secret",
        ));
    }
    // The key is stored sealed first (as `pending`, which neither the monitor nor the sync reads), so the
    // exchange adapter can sign with it through the vault; it is removed again if the check fails.
    let plain = serde_json::to_vec(&creds).map_err(|_| ApiError::internal())?;
    let mut tx = s.db.begin().await?;
    let id = sqlx::query("INSERT INTO accounts (exchange, label, account_kind, secret, created_at) VALUES (?, ?, 'pending', '', ?)")
        .bind(ex.as_str())
        .bind(label)
        .bind(now_ms())
        .execute(&mut *tx)
        .await?
        .last_insert_rowid();
    let sealed = s
        .sealer
        .seal(&format!("account:{id}"), &plain)
        .map_err(|_| ApiError::internal())?;
    sqlx::query("UPDATE accounts SET secret = ? WHERE id = ?")
        .bind(sealed)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let checked = check_new_key(s, ex, id).await;
    let check = match checked {
        Ok(c) if c.read_only => c,
        other => {
            sqlx::query("DELETE FROM accounts WHERE id = ?")
                .bind(id)
                .execute(&s.db)
                .await?;
            return Err(match other {
                Ok(c) => ApiError::with_details(
                    StatusCode::BAD_REQUEST,
                    if ex == Exchange::Hyperliquid {
                        "this address cannot be used"
                    } else {
                        "only read-only keys are accepted"
                    },
                    json!(c.problems),
                )
                .with_issues(json!(crate::keycheck::issues_of(&c))),
                Err(e) => e,
            });
        }
    };
    sqlx::query("UPDATE accounts SET account_kind = ?, ip_restricted = ? WHERE id = ?")
        .bind(&check.account_kind)
        .bind(check.ip_restricted.map(i64::from))
        .bind(id)
        .execute(&s.db)
        .await?;
    account_changed(s, id).await;
    Ok((id, check))
}

/// `account.event@1` (`AccountChanged`): an account was added or removed (sealpilot.trial checks its equity floor).
async fn account_changed(s: &AppState, id: i64) {
    crate::plug::rules_sink::account_event(
        s,
        id,
        now_ms(),
        &sealpilot_exchange::stream::Event::AccountChanged,
    )
    .await;
}

pub async fn delete_account(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let n = sqlx::query("DELETE FROM accounts WHERE id = ?")
        .bind(id)
        .execute(&s.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "no such account"));
    }
    s.plug.labels.refresh(&s.db).await;
    account_changed(&s, id).await;
    Ok(Json(json!({"ok": true})))
}

/// The exchange's adapter (`exchange.<name>` plugin), if it runs.
pub fn adapter(s: &AppState, ex: &str) -> Option<Arc<dyn ExchangeAdapter>> {
    s.kernel
        .services_of::<dyn ExchangeAdapter>()
        .into_iter()
        .find(|(n, _)| n == ex)
        .map(|(_, a)| a)
}

/// Checks a stored key through the exchange's adapter.
async fn check_new_key(s: &AppState, ex: Exchange, id: i64) -> Result<KeyCheck, ApiError> {
    let a = adapter(s, ex.as_str()).ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            format!(
                "the exchange.{} plugin is off; turn it on under Plugins",
                ex.as_str()
            ),
        )
    })?;
    a.check_key(&ExchangeAccount {
        id,
        exchange: ex.as_str().into(),
        kind: "pending".into(),
    })
    .await
    .map_err(|e| match e.downcast_ref::<AdapterError>() {
        Some(e) => exchange_error(e.clone()),
        None => ApiError::new(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    })
}

fn exchange_error(e: AdapterError) -> ApiError {
    match e {
        AdapterError::Restricted => ApiError::new(
            StatusCode::BAD_GATEWAY,
            "the exchange blocks this server's location (HTTP 451); run SealPilot on a server in a supported region",
        ),
        AdapterError::Refused(m) => ApiError::new(StatusCode::BAD_REQUEST, format!("the exchange refused the key: {m}")),
        other => ApiError::new(StatusCode::BAD_GATEWAY, other.to_string()),
    }
}

// ---------- rules ----------

/// The offset east of UTC, in minutes, of an IANA zone at a moment (daylight saving included).
pub fn zone_offset(name: &str, at_ms: i64) -> Option<i32> {
    // jiff's bundled time zone database: the same answer on every host (the container has no zoneinfo).
    let tz = jiff::tz::TimeZone::get(name).ok()?;
    let t = jiff::Timestamp::from_millisecond(at_ms).ok()?;
    Some(tz.to_offset(t).seconds() / 60)
}

async fn stored_rules(s: &AppState) -> Result<RuleSettings, ApiError> {
    let v: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'rules'")
        .fetch_optional(&s.db)
        .await?;
    Ok(v.and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default())
}

/// The rules, with the offset of a named zone worked out for now.
pub async fn load_rules(s: &AppState) -> Result<RuleSettings, ApiError> {
    let mut r = stored_rules(s).await?;
    if let Some(o) = r.tz_name.as_deref().and_then(|n| zone_offset(n, now_ms())) {
        r.tz_offset_min = o;
    }
    Ok(r)
}

/// Save the rules; note the time if a limit the trial scorecard uses, or the day's cut, changed.
async fn save_rules(s: &AppState, old: &RuleSettings, r: &RuleSettings) -> Result<(), ApiError> {
    sqlx::query("INSERT INTO settings (key, value) VALUES ('rules', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(serde_json::to_string(r).map_err(|_| ApiError::internal())?)
        .execute(&s.db)
        .await?;
    let changed = old.max_loss_usd != r.max_loss_usd
        || old.max_hold_hours != r.max_hold_hours
        || old.daily_loss_limit_usd != r.daily_loss_limit_usd
        || old.cooldown_after_win_min != r.cooldown_after_win_min
        || old.tz_offset_min != r.tz_offset_min;
    if changed {
        sqlx::query("INSERT INTO settings (key, value) VALUES ('rule_thresholds_changed_at', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
            .bind(now_ms().to_string())
            .execute(&s.db)
            .await?;
    }
    crate::monitor::kick(s);
    Ok(())
}

pub async fn get_rules(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Result<Json<RuleSettings>, ApiError> {
    Ok(Json(load_rules(&s).await?))
}

pub async fn put_rules(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(r): Json<RuleSettings>,
) -> Result<Json<RuleSettings>, ApiError> {
    match update_rules(&s, r).await {
        Ok(r) => Ok(Json(r)),
        Err(problems) if problems.is_empty() => Err(ApiError::internal()),
        Err(problems) => Err(ApiError::with_details(
            StatusCode::BAD_REQUEST,
            "invalid settings",
            json!(problems),
        )),
    }
}

/// Checks and saves new rules, as the Rules page does (also for `ai.coach` through the kernel's journal store).
/// `Err` lists the problems; empty when the database failed.
pub(crate) async fn update_rules(
    s: &AppState,
    mut r: RuleSettings,
) -> Result<RuleSettings, Vec<&'static str>> {
    let mut problems = r.problems();
    if let Some(n) = r.tz_name.as_deref() {
        match zone_offset(n, now_ms()) {
            Some(o) => r.tz_offset_min = o,
            None => problems.push("tz_name is not a known time zone"),
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    let old = load_rules(s).await.map_err(|_| Vec::new())?;
    save_rules(s, &old, &r).await.map_err(|_| Vec::new())?;
    Ok(r)
}

#[derive(Deserialize)]
pub struct BrowserZone {
    name: String,
}

/// The browser's time zone, sent when the app opens. Used unless a zone was set by hand.
pub async fn put_browser_zone(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(z): Json<BrowserZone>,
) -> Result<Json<RuleSettings>, ApiError> {
    let old = load_rules(&s).await?;
    if old.tz_source == "manual" || old.tz_name.as_deref() == Some(z.name.as_str()) {
        return Ok(Json(old));
    }
    let Some(o) = zone_offset(&z.name, now_ms()) else {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "unknown time zone"));
    };
    let mut r = old.clone();
    r.tz_name = Some(z.name);
    r.tz_source = "browser".into();
    r.tz_offset_min = o;
    save_rules(&s, &old, &r).await?;
    Ok(Json(r))
}

// ---------- channels ----------

pub async fn list_channels(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Result<Json<Value>, ApiError> {
    let rows: Vec<(i64, String, String, i64)> =
        sqlx::query_as("SELECT id, kind, label, enabled FROM channels ORDER BY id")
            .fetch_all(&s.db)
            .await?;
    Ok(Json(json!(rows
        .into_iter()
        .map(|(id, kind, label, enabled)| json!({"id": id, "kind": kind, "label": label, "enabled": enabled != 0}))
        .collect::<Vec<_>>())))
}

#[derive(Deserialize)]
pub struct NewChannel {
    #[serde(default)]
    label: String,
    config: ChannelConfig,
}

fn kind_name(kind: &str) -> &'static str {
    match kind {
        "telegram" => "Telegram",
        "discord" => "Discord",
        "wecom" => "WeCom",
        "serverchan" => "ServerChan",
        "pushplus" => "PushPlus",
        "resend" => "Resend",
        _ => "Email",
    }
}

pub async fn add_channel(
    _: Authed,
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(b): Json<NewChannel>,
) -> Result<Json<Value>, ApiError> {
    let label = match b.label.trim() {
        "" => kind_name(b.config.kind()),
        l => l,
    };
    if label.chars().count() > 40 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "label: at most 40 characters",
        ));
    }
    // A channel is kept only after a test message got through: stored disabled, tested by its plugin
    // (`notify.<kind>`, which reads the sealed row through the kernel), then enabled or deleted.
    let zh = load_rules(&s)
        .await
        .map(|r| r.alert_lang == "zh")
        .unwrap_or(false);
    let hello = if zh {
        "SealPilot 已连接：提醒会发到这里。"
    } else {
        "SealPilot is connected: alerts will arrive here."
    };
    let kind = b.config.kind();
    let plain = serde_json::to_vec(&b.config).map_err(|_| ApiError::internal())?;
    let mut tx = s.db.begin().await?;
    let id = sqlx::query(
        "INSERT INTO channels (kind, label, enabled, secret, created_at) VALUES (?, ?, 0, '', ?)",
    )
    .bind(kind)
    .bind(label)
    .bind(now_ms())
    .execute(&mut *tx)
    .await?
    .last_insert_rowid();
    let sealed = s
        .sealer
        .seal(&format!("channel:{id}"), &plain)
        .map_err(|_| ApiError::internal())?;
    sqlx::query("UPDATE channels SET secret = ? WHERE id = ?")
        .bind(sealed)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let tested = plugin_rpc(
        &s,
        &headers,
        &format!("notify.{kind}"),
        "test",
        json!({"id": id, "title": "SealPilot", "text": hello}),
    )
    .await;
    match tested {
        Ok(_) => {
            sqlx::query("UPDATE channels SET enabled = 1 WHERE id = ?")
                .bind(id)
                .execute(&s.db)
                .await?;
            crate::alert_sink::changed(&s, "channels").await;
            Ok(Json(json!({"id": id})))
        }
        Err(e) => {
            sqlx::query("DELETE FROM channels WHERE id = ?")
                .bind(id)
                .execute(&s.db)
                .await?;
            crate::alert_sink::changed(&s, "channels").await;
            Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!(
                    "the test message did not go through, so nothing was saved: {}",
                    e.message
                ),
            ))
        }
    }
}

pub async fn test_channel(
    _: Authed,
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let kind: Option<String> = sqlx::query_scalar("SELECT kind FROM channels WHERE id = ?")
        .bind(id)
        .fetch_optional(&s.db)
        .await?;
    let kind = kind.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such channel"))?;
    plugin_rpc(
        &s,
        &headers,
        &format!("notify.{kind}"),
        "test",
        json!({"id": id}),
    )
    .await?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
pub struct ChannelPatch {
    enabled: bool,
}

pub async fn patch_channel(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(b): Json<ChannelPatch>,
) -> Result<Json<Value>, ApiError> {
    let n = sqlx::query("UPDATE channels SET enabled = ? WHERE id = ?")
        .bind(b.enabled)
        .bind(id)
        .execute(&s.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "no such channel"));
    }
    crate::alert_sink::changed(&s, "channels").await;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
pub struct TelegramLookup {
    bot_token: String,
}

/// Help with Telegram setup: the bot's name and the chats that wrote to it, so nobody has to find a chat id by hand.
pub async fn telegram_lookup(
    _: Authed,
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(b): Json<TelegramLookup>,
) -> Result<Json<Value>, ApiError> {
    let v = plugin_rpc(
        &s,
        &headers,
        "notify.telegram",
        "lookup",
        json!({"bot_token": b.bot_token}),
    )
    .await
    .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.message))?;
    Ok(Json(json!({"bot": v["bot"], "chats": v["chats"]})))
}

pub async fn delete_channel(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let n = sqlx::query("DELETE FROM channels WHERE id = ?")
        .bind(id)
        .execute(&s.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "no such channel"));
    }
    crate::alert_sink::changed(&s, "channels").await;
    Ok(Json(json!({"ok": true})))
}

/// Why a plugin rpc did not succeed: the message for the owner, and whether the plugin is off.
#[derive(Debug)]
pub struct RpcError {
    pub message: String,
    pub off: bool,
}

impl From<RpcError> for ApiError {
    fn from(e: RpcError) -> Self {
        let code = if e.off {
            StatusCode::CONFLICT
        } else {
            StatusCode::BAD_GATEWAY
        };
        ApiError::new(code, e.message)
    }
}

/// Calls a plugin's rpc (`POST /api/p/<plugin>/rpc/<method>`) through the kernel router, in-process. The kernel
/// checks the session itself, so the caller's `Cookie` is passed on (and stripped before the plugin sees it).
pub async fn plugin_rpc(
    s: &AppState,
    headers: &HeaderMap,
    plugin: &str,
    method: &str,
    body: Value,
) -> Result<Value, RpcError> {
    use tower::ServiceExt;
    let internal = |why: &str| {
        tracing::error!("rpc {plugin}/{method}: {why}");
        RpcError {
            message: "internal error".into(),
            off: false,
        }
    };
    let mut req = axum::http::Request::post(format!("/api/p/{plugin}/rpc/{method}"))
        .header("content-type", "application/json");
    if let Some(c) = headers.get(axum::http::header::COOKIE) {
        req = req.header(axum::http::header::COOKIE, c);
    }
    let req = req
        .body(axum::body::Body::from(body.to_string()))
        .map_err(|_| internal("request"))?;
    let resp = s
        .kernel
        .router()
        .oneshot(req)
        .await
        .map_err(|_| internal("router"))?;
    let status = resp.status();
    let bytes = http_body_util::BodyExt::collect(resp.into_body())
        .await
        .map_err(|_| internal("body"))?
        .to_bytes();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    if status == StatusCode::NOT_FOUND {
        return Err(RpcError {
            message: format!("the {plugin} plugin is off"),
            off: true,
        });
    }
    if !status.is_success() {
        let why = v["error"]
            .as_str()
            .unwrap_or("the channel refused the message");
        let why = why.strip_prefix("invalid configuration: ").unwrap_or(why);
        return Err(RpcError {
            message: why.to_string(),
            off: false,
        });
    }
    Ok(v)
}
