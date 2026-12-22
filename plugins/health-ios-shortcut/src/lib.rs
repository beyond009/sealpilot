//! `health.ios-shortcut`: iPhone Health, sent by a Shortcut on the owner's phone each morning.
//!
//! - Hook: `POST /hook/health.ios-shortcut/` with the plugin's hook token (`Authorization: Bearer …` or
//!   `?token=…`), a 64 KiB body cap and 30 sends an hour, all enforced by the kernel. The app keeps the old
//!   `/hook/health` and `/hook/health/{token}` paths as aliases: it checks the old token, then hands the request
//!   to this hook through `Kernel::call_hook`.
//! - Storage: the app's `health_days` table, adopted in place (`[storage] adopt`); one row per local day, a later
//!   send the same day fills in or replaces the figures it carries.
//! - Service: `health:ios-shortcut` ([`HealthStore`]) for the state-of-mind feature and plugins with
//!   `read:health`.
//! - Service: `health.link:ios-shortcut` ([`HealthLink`]): the Shortcut's token (only its hash is kept, in the
//!   plugin's KV). The app's old hook addresses check sends against it; `ai.mind`'s iPhone Health card sets it
//!   up and cuts it off (`write:health`).
//! - Event: `health.day@1` after each stored send.
//! - Browser part: a `settings.section` card fed by the `status` rpc.
//!
//! The figures are never logged.

pub mod parse;

use std::sync::Arc;

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use schemars::JsonSchema;
use sealpilot_kernel::events::HealthDay;
use sealpilot_kernel::{
    BoxFuture, Ctx, HealthDayRecord, HealthLink, HealthLinkState, HealthSend, HealthStore,
    HookLimits, Locale, Manifest, Plugin, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const ID: &str = "health.ios-shortcut";
/// Largest body a send may have.
pub const BODY_LIMIT: usize = 64 * 1024;
/// Sends per rolling hour.
pub const PER_HOUR: u32 = 30;
const LAST_SEND: &str = "last_send";
/// KV key of the Shortcut's token ([`TokenRecord`]).
pub const TOKEN_KEY: &str = "shortcut_token";
const DAY_MS: i64 = 86_400_000;

/// Settings shown on the plugin page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(title = "iPhone Health")]
pub struct Config {
    /// How many days back a send may date its figures (the `date` field).
    #[schemars(range(min = 1, max = 366), title = "Oldest day accepted")]
    #[schemars(extend("x-i18n" = {
        "zh": {"title": "最早可接收的天数", "description": "一次发送中的日期（date 字段）最多可以早于今天多少天。"},
        "en": {"title": "Oldest day accepted", "description": "How many days back a send may date its figures (the date field)."}
    }))]
    pub max_age_days: u32,
    /// Keep the last send as it arrived, to show on the settings page (never logged).
    #[schemars(title = "Keep the last send")]
    #[schemars(extend("x-i18n" = {
        "zh": {"title": "保留最近一次发送的原文", "description": "在设置页面显示最近一次收到的原始内容（不会写入日志）。"},
        "en": {"title": "Keep the last send", "description": "Show the last send as it arrived on the settings page (never logged)."}
    }))]
    pub keep_last_raw: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            max_age_days: 31,
            keep_last_raw: true,
        }
    }
}

pub struct HealthPlugin;

sealpilot_kernel::builtin!(|| Box::new(HealthPlugin));

impl Plugin for HealthPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn config_schema(&self) -> Option<Value> {
        serde_json::to_value(schemars::schema_for!(Config)).ok()
    }

    fn apply<'a>(&'a self, ctx: Ctx, config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let config: Config = if config.as_object().is_some_and(|o| o.is_empty()) {
                Config::default()
            } else {
                serde_json::from_value(config)?
            };
            let store: Arc<dyn HealthStore> = Arc::new(Store { ctx: ctx.clone() });
            ctx.provide::<dyn HealthStore>("ios-shortcut", store)?;
            ctx.provide::<dyn HealthLink>("ios-shortcut", Arc::new(Link { ctx: ctx.clone() }))?;
            let hook_ctx = ctx.clone();
            let cfg = Arc::new(config);
            ctx.hook(
                Router::new().route(
                    "/",
                    post(move |body: String| {
                        let (ctx, cfg) = (hook_ctx.clone(), cfg.clone());
                        async move { receive(&ctx, &cfg, &body).await }
                    }),
                ),
                HookLimits {
                    max_body: BODY_LIMIT,
                    per_hour: PER_HOUR,
                    require_token: true,
                },
            )?;
            ctx.rpc("status", |ctx: Ctx, _| async move { status(&ctx).await })?;
            Ok(())
        })
    }
}

/// `YYYY-MM-DD` of a day number (days since 1970-01-01).
pub fn day_string(day: i64) -> String {
    (chrono::NaiveDate::default() + chrono::Duration::days(day))
        .format("%Y-%m-%d")
        .to_string()
}

fn local_day(ms: i64, tz_offset_min: i32) -> i64 {
    (ms + tz_offset_min as i64 * 60_000).div_euclid(DAY_MS)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn deny(status: StatusCode, msg: &str) -> axum::response::Response {
    (status, Json(json!({"ok": false, "error": msg}))).into_response()
}

async fn tz_offset(ctx: &Ctx) -> i32 {
    match ctx.get::<dyn Locale>() {
        Some(l) => l.tz_offset_min().await,
        None => 0,
    }
}

/// One send: read, range-check, upsert the day, remember the send, emit `health.day@1`.
async fn receive(ctx: &Ctx, cfg: &Config, body: &str) -> axum::response::Response {
    let now = now_ms();
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return deny(StatusCode::BAD_REQUEST, "the body must be JSON");
    };
    let (d, date, dropped) = parse::parse(&v);
    let tz = tz_offset(ctx).await;
    let today = local_day(now, tz);
    let day = match date {
        Some(ds) => match chrono::NaiveDate::parse_from_str(&ds, "%Y-%m-%d") {
            Ok(nd) => nd
                .signed_duration_since(chrono::NaiveDate::default())
                .num_days(),
            Err(_) => return deny(StatusCode::BAD_REQUEST, "date must be YYYY-MM-DD"),
        },
        // Last night's sleep belongs to the trading day it is sent on.
        None => today,
    };
    let max_age = cfg.max_age_days.clamp(1, 366) as i64;
    if day > today || day < today - max_age {
        return deny(
            StatusCode::BAD_REQUEST,
            &format!("date must be within the last {max_age} days"),
        );
    }
    let parsed = json!({"day": day_string(day), "sleep_min": d.sleep_min, "hrv_ms": d.hrv_ms,
        "resting_hr": d.resting_hr, "steps": d.steps, "dropped": dropped});
    let any = d.any();
    if any {
        let r = ctx
            .db()
            .execute(
                "INSERT INTO health_days (day, ts, sleep_min, hrv_ms, resting_hr, steps) VALUES (?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (day) DO UPDATE SET ts = excluded.ts, \
                 sleep_min = COALESCE(excluded.sleep_min, sleep_min), hrv_ms = COALESCE(excluded.hrv_ms, hrv_ms), \
                 resting_hr = COALESCE(excluded.resting_hr, resting_hr), steps = COALESCE(excluded.steps, steps)",
                &[
                    json!(day),
                    json!(now),
                    json!(d.sleep_min),
                    json!(d.hrv_ms),
                    json!(d.resting_hr),
                    json!(d.steps),
                ],
            )
            .await;
        if let Err(e) = r {
            tracing::error!(plugin = ID, error = %e, "could not store the figures");
            return deny(
                StatusCode::INTERNAL_SERVER_ERROR,
                "could not store the figures",
            );
        }
    }
    let send = HealthSend {
        at: now,
        raw: cfg.keep_last_raw.then(|| body.chars().take(2000).collect()),
        parsed: Some(parsed.clone()),
    };
    if let Err(e) = ctx.kv().set(LAST_SEND, &send).await {
        tracing::warn!(plugin = ID, error = %e, "could not keep the last send");
    }
    if !any {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "no figure could be read", "parsed": parsed})),
        )
            .into_response();
    }
    if let Err(e) = ctx
        .emit(HealthDay {
            day: day_string(day),
        })
        .await
    {
        tracing::warn!(plugin = ID, error = %e, "health.day not emitted");
    }
    (StatusCode::OK, Json(json!({"ok": true, "parsed": parsed}))).into_response()
}

/// The `status` rpc: recent days and the last send, for the settings card.
async fn status(ctx: &Ctx) -> Result<Value> {
    let store = Store { ctx: ctx.clone() };
    let days: Vec<Value> = store
        .days(14)
        .await?
        .into_iter()
        .map(|d| {
            let mut v = json!(d);
            v["date"] = json!(day_string(d.day));
            v
        })
        .collect();
    let last = store.last_send().await?;
    Ok(json!({
        "hook_path": format!("/hook/{ID}/"),
        "days": days,
        "last_at": last.as_ref().map(|l| l.at),
        "last_parsed": last.and_then(|l| l.parsed),
    }))
}

/// The `health:ios-shortcut` service over the adopted table and the plugin's KV.
struct Store {
    ctx: Ctx,
}

fn num(row: &serde_json::Map<String, Value>, k: &str) -> Option<f64> {
    row.get(k).and_then(Value::as_f64)
}

#[async_trait]
impl HealthStore for Store {
    async fn days(&self, limit: u32) -> Result<Vec<HealthDayRecord>> {
        let rows = self
            .ctx
            .db()
            .fetch_all(
                "SELECT day, ts, sleep_min, hrv_ms, resting_hr, steps FROM health_days ORDER BY day DESC LIMIT ?",
                &[json!(limit.min(10_000))],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| HealthDayRecord {
                day: r.get("day").and_then(Value::as_i64).unwrap_or(0),
                ts: r.get("ts").and_then(Value::as_i64).unwrap_or(0),
                sleep_min: num(r, "sleep_min"),
                hrv_ms: num(r, "hrv_ms"),
                resting_hr: num(r, "resting_hr"),
                steps: num(r, "steps"),
            })
            .collect())
    }

    async fn last_send(&self) -> Result<Option<HealthSend>> {
        self.ctx.kv().get(LAST_SEND).await
    }
}

/// The Shortcut's token as kept in the plugin's KV: a hash, never the token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenRecord {
    /// Hex SHA-256 of the token.
    pub hash: String,
    pub created_at: i64,
}

/// Hex SHA-256 of a token.
pub fn token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// The `health.link:ios-shortcut` service: the Shortcut's token.
struct Link {
    ctx: Ctx,
}

#[async_trait]
impl HealthLink for Link {
    async fn state(&self) -> Result<HealthLinkState> {
        let t: Option<TokenRecord> = self.ctx.kv().get(TOKEN_KEY).await?;
        Ok(HealthLinkState {
            token_set: t.is_some(),
            created_at: t.map(|t| t.created_at),
        })
    }

    async fn new_token(&self) -> Result<String> {
        use rand::TryRng;
        let mut b = [0u8; 32];
        rand::rngs::SysRng.try_fill_bytes(&mut b).expect("os rng");
        let token = format!("sph_{}", hex::encode(b));
        let rec = TokenRecord {
            hash: token_hash(&token),
            created_at: now_ms(),
        };
        self.ctx.kv().set(TOKEN_KEY, &rec).await?;
        Ok(token)
    }

    async fn check_token(&self, token: &str) -> Result<bool> {
        let t: Option<TokenRecord> = self.ctx.kv().get(TOKEN_KEY).await?;
        Ok(t.is_some_and(|t| same(&token_hash(token), &t.hash)))
    }

    async fn disconnect(&self, wipe: bool) -> Result<()> {
        self.ctx.kv().delete(TOKEN_KEY).await?;
        self.ctx.kv().delete(LAST_SEND).await?;
        if wipe {
            self.ctx
                .db()
                .execute("DELETE FROM health_days", &[])
                .await?;
        }
        Ok(())
    }
}

sealpilot_kernel::assert_manifest!("plugin.toml");

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use sealpilot_kernel::testing::{eventually, manifest_toml, test_kernel, FnPlugin};
    use std::sync::Mutex;
    use std::time::Duration;
    use tower::ServiceExt;

    #[test]
    fn schema_has_the_fields() {
        let s = HealthPlugin.config_schema().unwrap();
        assert_eq!(s["properties"]["max_age_days"]["maximum"], json!(366));
        assert_eq!(s["properties"]["keep_last_raw"]["type"], json!("boolean"));
        assert!(s["properties"]["max_age_days"]["x-i18n"]["zh"]["title"].is_string());
        sealpilot_kernel::validate_config(&s, &json!({"max_age_days": 7})).unwrap();
        assert!(sealpilot_kernel::validate_config(&s, &json!({"max_age_days": 0})).is_err());
        assert!(sealpilot_kernel::validate_config(&s, &json!({"nope": 1})).is_err());
    }

    #[tokio::test]
    async fn hook_stores_the_day_serves_it_and_emits() {
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let s2 = seen.clone();
        let listener = FnPlugin::new(
            &manifest_toml(
                "acme.listen",
                "default = \"on\"\n[permissions]\nread = [\"health\"]\n[inject]\noptional = [\"health\"]\n[events]\nlisten = [\"health.day@1\"]",
            ),
            move |ctx, _| {
                let s2 = s2.clone();
                Box::pin(async move {
                    ctx.on::<HealthDay>(move |_, ev| {
                        s2.lock().unwrap().push(ev.day.clone());
                        Box::pin(async {})
                    })?;
                    Ok(())
                })
            },
        );
        let tk = test_kernel()
            .plugin(Box::new(HealthPlugin))
            .plugin(listener)
            .start()
            .await
            .unwrap();
        // The app's migration made the table before the kernel started; here the test makes it.
        sqlx::query("CREATE TABLE health_days (day INTEGER PRIMARY KEY, ts INTEGER NOT NULL, sleep_min REAL, hrv_ms REAL, resting_hr REAL, steps REAL)")
            .execute(tk.pool())
            .await
            .unwrap();
        tk.settle().await;
        assert_eq!(tk.state_of(ID), Some(sealpilot_kernel::PluginState::Active));
        let token = tk.rotate_hook_token(ID).await.unwrap();
        let app = tk.router();
        let date = day_string(local_day(now_ms(), 0) - 1);
        let res = app
            .clone()
            .oneshot(
                Request::post(format!("/hook/{ID}/?token={token}"))
                    .body(Body::from(
                        json!({"sleep": "7 hr 23 min", "steps": "8,412", "date": date}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let st = res.status();
        let body: Value =
            serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(body["parsed"]["sleep_min"], json!(443.0));
        assert!(
            eventually(Duration::from_secs(2), || seen.lock().unwrap().as_slice()
                == [date.clone()])
            .await
        );

        let store = tk.service::<dyn HealthStore>().unwrap();
        let days = store.days(5).await.unwrap();
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].steps, Some(8412.0));
        assert!(store.last_send().await.unwrap().unwrap().raw.is_some());

        // Too old for the configured window.
        tk.configure(ID, json!({"max_age_days": 1, "keep_last_raw": false}))
            .await
            .unwrap();
        let old = day_string(local_day(now_ms(), 0) - 5);
        let res = app
            .clone()
            .oneshot(
                Request::post(format!("/hook/{ID}/"))
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(json!({"steps": 5, "date": old}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        // Disabled: no hook, no service.
        tk.disable(ID).await.unwrap();
        assert!(tk.service::<dyn HealthStore>().is_none());
        let res = app
            .oneshot(
                Request::post(format!("/hook/{ID}/?token={token}"))
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    /// `health.link` admits data and can delete it, so a consumer needs `write:health` too; the token is kept
    /// only as a hash, checked in constant time, and disconnecting can wipe the days.
    #[tokio::test]
    async fn the_link_needs_write_health_and_keeps_only_a_hash() {
        type Slot = Arc<Mutex<Option<Ctx>>>;
        let keeper = |id: &str, extra: &str, slot: Slot| {
            FnPlugin::new(
                &manifest_toml(
                    id,
                    &format!("default = \"on\"\n[inject]\noptional = [\"health\", \"health.link\"]\n[permissions]\n{extra}"),
                ),
                move |ctx, _| {
                    let slot = slot.clone();
                    Box::pin(async move {
                        *slot.lock().unwrap() = Some(ctx);
                        Ok(())
                    })
                },
            )
        };
        let (reader, writer): (Slot, Slot) = Default::default();
        let tk = test_kernel()
            .plugin(Box::new(HealthPlugin))
            .plugin(keeper("acme.reader", "read = [\"health\"]", reader.clone()))
            .plugin(keeper(
                "acme.writer",
                "read = [\"health\"]\nwrite = [\"health\"]",
                writer.clone(),
            ))
            .start()
            .await
            .unwrap();
        sqlx::query("CREATE TABLE health_days (day INTEGER PRIMARY KEY, ts INTEGER NOT NULL, sleep_min REAL, hrv_ms REAL, resting_hr REAL, steps REAL)")
            .execute(tk.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO health_days (day, ts, steps) VALUES (1, 1, 5)")
            .execute(tk.pool())
            .await
            .unwrap();
        tk.settle().await;
        let reader = reader.lock().unwrap().clone().unwrap();
        let writer = writer.lock().unwrap().clone().unwrap();
        assert!(reader.get::<dyn HealthStore>().is_some());
        assert!(
            reader.get::<dyn HealthLink>().is_none(),
            "read:health is not enough"
        );
        let audit = tk.audit_log(Some("acme.reader"), 10).await.unwrap();
        assert!(audit
            .iter()
            .any(|e| !e.ok && e.permission == "write:health"));

        let link = writer.get::<dyn HealthLink>().unwrap();
        assert!(!link.state().await.unwrap().token_set);
        let token = link.new_token().await.unwrap();
        assert!(token.starts_with("sph_") && token.len() == 68);
        assert!(link.state().await.unwrap().token_set);
        assert!(link.check_token(&token).await.unwrap());
        assert!(!link.check_token("sph_wrong").await.unwrap());
        let stored: String =
            sqlx::query_scalar("SELECT value FROM kernel_kv WHERE plugin = ? AND key = ?")
                .bind(ID)
                .bind(TOKEN_KEY)
                .fetch_one(tk.pool())
                .await
                .unwrap();
        assert!(!stored.contains(&token) && stored.contains(&token_hash(&token)));
        // A new token replaces the old one.
        let again = link.new_token().await.unwrap();
        assert!(!link.check_token(&token).await.unwrap());
        assert!(link.check_token(&again).await.unwrap());

        link.disconnect(false).await.unwrap();
        assert!(!link.check_token(&again).await.unwrap());
        assert_eq!(
            writer
                .get::<dyn HealthStore>()
                .unwrap()
                .days(5)
                .await
                .unwrap()
                .len(),
            1
        );
        link.new_token().await.unwrap();
        link.disconnect(true).await.unwrap();
        assert!(writer
            .get::<dyn HealthStore>()
            .unwrap()
            .days(5)
            .await
            .unwrap()
            .is_empty());
    }
}
