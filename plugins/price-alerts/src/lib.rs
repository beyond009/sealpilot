//! `sealpilot.price-alerts`: 24/7 target price alerts over public mark-price streams.
//!
//! - Routes under `/api/p/sealpilot.price-alerts/`:
//!   - `GET /alerts` — alerts enriched with latest prices & distance, trigger history, stream status,
//!     instrument suggestions (open positions + recent trades), exchanges, and plugin config.
//!   - `POST /alerts` — create a new alert.
//!   - `PUT /alerts/{id}` — update / pause / resume / re-arm an alert.
//!   - `DELETE /alerts/{id}` — delete an alert.
//!   - `DELETE /history` — clear trigger history.
//! - UI: `nav.page` (`price-alerts`, mounted at `#price-alerts` in the Watch group).

pub mod engine;
pub mod eval;
pub mod store;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, put};
use axum::{Json, Router};
use schemars::JsonSchema;
use sealpilot_kernel::exchange::ExchangeAdapter;
use sealpilot_kernel::{BoxFuture, Ctx, Manifest, Plugin, Result, TradeQuery};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::engine::Engine;
use crate::eval::{Direction, PriceAlert, RepeatMode};
use crate::store::{NewAlert, UpdateAlert};

pub const ID: &str = "sealpilot.price-alerts";

/// Exchanges that do not expose a public mark-price stream (watched via `live.pass@1`).
const NO_MARK_STREAM: &[&str] = &["tastytrade"];

/// Settings shown on the Plugins page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(title = "Price alerts")]
pub struct Config {
    #[schemars(title = "Default cooldown (minutes)")]
    #[schemars(range(min = 1, max = 10080))]
    #[schemars(extend("x-i18n" = {
        "zh": {"title": "默认重复冷却（分钟）", "description": "创建重复模式价格报警时默认使用的最小再次提醒间隔。"},
        "en": {"title": "Default cooldown (minutes)", "description": "Default minimum interval between repeated notifications for a repeat-mode price alert."}
    }))]
    pub default_cooldown_min: u32,
    #[schemars(title = "Max trigger history")]
    #[schemars(range(min = 20, max = 2000))]
    #[schemars(extend("x-i18n" = {
        "zh": {"title": "触发历史保留条数", "description": "最多保留多少条历史触发记录，超出后自动清理最早记录。"},
        "en": {"title": "Max trigger history", "description": "Maximum number of trigger history records to keep; older entries are pruned automatically."}
    }))]
    pub max_history: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            default_cooldown_min: 60,
            max_history: 200,
        }
    }
}

pub struct PriceAlertsPlugin;

sealpilot_kernel::builtin!(|| Box::new(PriceAlertsPlugin));

/// Makes sure this crate is linked, so its `BUILTIN` entry exists. Call once at start-up.
pub fn link() -> usize {
    let ctor: fn() -> Box<dyn Plugin> = plugin;
    std::hint::black_box(ctor);
    1
}

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(PriceAlertsPlugin)
}

impl Plugin for PriceAlertsPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn config_schema(&self) -> Option<Value> {
        serde_json::to_value(schemars::schema_for!(Config)).ok()
    }

    fn apply<'a>(&'a self, ctx: Ctx, config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let cfg: Config = if config.as_object().is_none_or(|o| o.is_empty()) {
                Config::default()
            } else {
                serde_json::from_value(config)?
            };
            ctx.db()
                .migrate(&store::migrations(ctx.db().prefix()))
                .await?;
            let engine = Engine::start(ctx.clone(), cfg.clone()).await?;
            ctx.route(routes(&ctx, engine, cfg))?;
            Ok(())
        })
    }
}

fn fail(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({"error": msg}))).into_response()
}

fn internal(e: anyhow::Error) -> Response {
    tracing::warn!(plugin = ID, "price-alerts route: {e:#}");
    fail(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
}

#[derive(Debug, Deserialize)]
struct CreateBody {
    exchange: String,
    inst: String,
    direction: String,
    target_px: f64,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    cooldown_min: Option<i64>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct UpdateBody {
    #[serde(default)]
    direction: Option<String>,
    #[serde(default)]
    target_px: Option<f64>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    cooldown_min: Option<i64>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
}

fn routes(ctx: &Ctx, engine: Arc<Engine>, cfg: Config) -> Router<()> {
    let (c1, e1, cfg1) = (ctx.clone(), engine.clone(), cfg.clone());
    let (c2, e2, cfg2) = (ctx.clone(), engine.clone(), cfg);
    let (c3, e3) = (ctx.clone(), engine.clone());
    let (c4, e4) = (ctx.clone(), engine);
    let c5 = ctx.clone();

    Router::new()
        .route(
            "/alerts",
            get(move || {
                let (ctx, engine, cfg) = (c1.clone(), e1.clone(), cfg1.clone());
                async move { list_handler(&ctx, &engine, &cfg).await.unwrap_or_else(internal) }
            })
            .post(move |body: Result<Json<CreateBody>, axum::extract::rejection::JsonRejection>| {
                let (ctx, engine, cfg) = (c2.clone(), e2.clone(), cfg2.clone());
                async move {
                    match body {
                        Ok(Json(b)) => create_handler(&ctx, &engine, &cfg, b)
                            .await
                            .unwrap_or_else(internal),
                        Err(e) => fail(StatusCode::BAD_REQUEST, &format!("invalid JSON: {e}")),
                    }
                }
            }),
        )
        .route(
            "/alerts/{id}",
            put(
                move |Path(id): Path<i64>,
                      body: Result<Json<UpdateBody>, axum::extract::rejection::JsonRejection>| {
                    let (ctx, engine) = (c3.clone(), e3.clone());
                    async move {
                        match body {
                            Ok(Json(b)) => update_handler(&ctx, &engine, id, b)
                                .await
                                .unwrap_or_else(internal),
                            Err(e) => fail(StatusCode::BAD_REQUEST, &format!("invalid JSON: {e}")),
                        }
                    }
                },
            )
            .delete(move |Path(id): Path<i64>| {
                let (ctx, engine) = (c4.clone(), e4.clone());
                async move { delete_handler(&ctx, &engine, id).await.unwrap_or_else(internal) }
            }),
        )
        .route(
            "/history",
            delete(move || {
                let ctx = c5.clone();
                async move { clear_history_handler(&ctx).await.unwrap_or_else(internal) }
            }),
        )
}

fn enrich_alert(a: &PriceAlert, prices: &HashMap<(String, String), (f64, i64)>) -> Value {
    let key = (a.exchange.clone(), a.inst.clone());
    let (current_px, current_px_at) = match prices.get(&key) {
        Some(&(px, ts)) => (Some(px), Some(ts)),
        None => (None, None),
    };
    let distance_pct = current_px
        .filter(|px| px.is_finite() && *px > 0.0)
        .map(|px| (a.target_px - px) / px);
    let mut v = serde_json::to_value(a).unwrap_or_else(|_| json!({}));
    if let Some(obj) = v.as_object_mut() {
        obj.insert("current_px".into(), json!(current_px));
        obj.insert("current_px_at".into(), json!(current_px_at));
        obj.insert("distance_pct".into(), json!(distance_pct));
    }
    v
}

#[derive(Debug, Serialize)]
struct Suggestion {
    exchange: String,
    inst: String,
    base: String,
    source: &'static str,
    mark: Option<f64>,
}

#[derive(Debug, Serialize)]
struct ExchangeOption {
    id: String,
    supports_mark_stream: bool,
    has_account: bool,
}

async fn list_handler(ctx: &Ctx, engine: &Engine, cfg: &Config) -> anyhow::Result<Response> {
    let guard = engine.state_lock.lock().await;
    let alerts = store::list_alerts(ctx).await?;
    let history = store::list_history(ctx, cfg.max_history.min(200)).await?;
    let (prices, streams, inst_streams) = engine.snapshot(ctx.now_ms());
    drop(guard);

    let accounts = ctx.accounts().list().await.unwrap_or_default();
    let ex_by_acc: HashMap<i64, String> = accounts
        .iter()
        .map(|a| (a.id, a.exchange.to_ascii_lowercase()))
        .collect();
    let connected_exchanges: HashSet<String> = ex_by_acc.values().cloned().collect();

    let mut seen_inst: HashSet<(String, String)> = HashSet::new();
    let mut suggestions: Vec<Suggestion> = Vec::new();

    if let Ok(live_positions) = ctx.trades().live(vec![]).await {
        for p in live_positions {
            let Some(ex) = ex_by_acc.get(&p.account) else {
                continue;
            };
            let Ok(inst) = eval::canonical_inst(ex, &p.inst) else {
                continue;
            };
            let key = (ex.clone(), inst.clone());
            if seen_inst.insert(key.clone()) {
                let mark = prices.get(&key).map(|(px, _)| *px);
                suggestions.push(Suggestion {
                    exchange: ex.clone(),
                    inst,
                    base: p.base,
                    source: "position",
                    mark,
                });
            }
        }
    }

    if let Ok(trips) = ctx
        .trades()
        .trips(TradeQuery {
            limit: Some(200),
            ..Default::default()
        })
        .await
    {
        for rec in trips {
            let Some(ex) = ex_by_acc.get(&rec.account) else {
                continue;
            };
            let Ok(inst) = eval::canonical_inst(ex, &rec.trip.inst) else {
                continue;
            };
            let key = (ex.clone(), inst.clone());
            if seen_inst.insert(key.clone()) {
                let mark = prices.get(&key).map(|(px, _)| *px);
                suggestions.push(Suggestion {
                    exchange: ex.clone(),
                    inst,
                    base: rec.trip.base,
                    source: "history",
                    mark,
                });
            }
        }
    }

    let exchange_ids: BTreeSet<String> = ctx
        .all::<dyn ExchangeAdapter>()
        .into_iter()
        .map(|(name, _)| name.to_ascii_lowercase())
        .collect();
    suggestions.retain(|s| exchange_ids.contains(&s.exchange));
    let mut exchanges: Vec<ExchangeOption> = exchange_ids
        .into_iter()
        .map(|id| ExchangeOption {
            supports_mark_stream: !NO_MARK_STREAM.contains(&id.as_str()),
            has_account: connected_exchanges.contains(&id),
            id,
        })
        .collect();
    exchanges.sort_by(|a, b| {
        b.has_account
            .cmp(&a.has_account)
            .then_with(|| a.id.cmp(&b.id))
    });

    let enriched: Vec<Value> = alerts.iter().map(|a| enrich_alert(a, &prices)).collect();
    Ok(Json(json!({
        "alerts": enriched,
        "history": history,
        "streams": streams,
        "inst_streams": inst_streams,
        "suggestions": suggestions,
        "exchanges": exchanges,
        "config": cfg,
    }))
    .into_response())
}

async fn create_handler(
    ctx: &Ctx,
    engine: &Engine,
    cfg: &Config,
    b: CreateBody,
) -> anyhow::Result<Response> {
    let exchange = match eval::normalize_exchange(&b.exchange) {
        Ok(v) => v,
        Err(msg) => return Ok(fail(StatusCode::BAD_REQUEST, &msg)),
    };
    if ctx.get_named::<dyn ExchangeAdapter>(&exchange).is_none() {
        return Ok(fail(StatusCode::BAD_REQUEST, "unknown exchange"));
    }
    let inst = match eval::canonical_inst(&exchange, &b.inst) {
        Ok(v) => v,
        Err(msg) => return Ok(fail(StatusCode::BAD_REQUEST, &msg)),
    };
    let Some(direction) = Direction::parse(&b.direction) else {
        return Ok(fail(
            StatusCode::BAD_REQUEST,
            "direction must be 'above' or 'below'",
        ));
    };
    let target_px = match eval::validate_target_px(b.target_px) {
        Ok(v) => v,
        Err(msg) => return Ok(fail(StatusCode::BAD_REQUEST, &msg)),
    };
    let mode = match b.mode.as_deref() {
        None => RepeatMode::Once,
        Some(raw) => match RepeatMode::parse(raw) {
            Some(m) => m,
            None => {
                return Ok(fail(
                    StatusCode::BAD_REQUEST,
                    "mode must be 'once' or 'repeat'",
                ))
            }
        },
    };
    let cooldown_min = match eval::validate_cooldown_min(
        b.cooldown_min.unwrap_or(cfg.default_cooldown_min as i64),
    ) {
        Ok(v) => v,
        Err(msg) => return Ok(fail(StatusCode::BAD_REQUEST, &msg)),
    };
    let note = match eval::normalize_note(b.note.as_deref().unwrap_or("")) {
        Ok(v) => v,
        Err(msg) => return Ok(fail(StatusCode::BAD_REQUEST, &msg)),
    };

    let created = store::create_alert(
        ctx,
        NewAlert {
            exchange: &exchange,
            inst: &inst,
            direction,
            target_px,
            mode,
            cooldown_min,
            note: &note,
            enabled: b.enabled.unwrap_or(true),
            now_ms: ctx.now_ms(),
        },
    )
    .await?;
    engine.reload(ctx).await?;
    let (prices, _, _) = engine.snapshot(ctx.now_ms());
    Ok((StatusCode::CREATED, Json(enrich_alert(&created, &prices))).into_response())
}

async fn update_handler(
    ctx: &Ctx,
    engine: &Engine,
    id: i64,
    b: UpdateBody,
) -> anyhow::Result<Response> {
    let guard = engine.state_lock.lock().await;
    let Some(existing) = store::get_alert(ctx, id).await? else {
        return Ok(fail(StatusCode::NOT_FOUND, "price alert not found"));
    };

    let direction = match b.direction.as_deref() {
        None => existing.direction,
        Some(raw) => match Direction::parse(raw) {
            Some(d) => d,
            None => {
                return Ok(fail(
                    StatusCode::BAD_REQUEST,
                    "direction must be 'above' or 'below'",
                ))
            }
        },
    };
    let target_px = match b.target_px {
        None => existing.target_px,
        Some(px) => match eval::validate_target_px(px) {
            Ok(v) => v,
            Err(msg) => return Ok(fail(StatusCode::BAD_REQUEST, &msg)),
        },
    };
    let mode = match b.mode.as_deref() {
        None => existing.mode,
        Some(raw) => match RepeatMode::parse(raw) {
            Some(m) => m,
            None => {
                return Ok(fail(
                    StatusCode::BAD_REQUEST,
                    "mode must be 'once' or 'repeat'",
                ))
            }
        },
    };
    let cooldown_min = match b.cooldown_min {
        None => existing.cooldown_min,
        Some(m) => match eval::validate_cooldown_min(m) {
            Ok(v) => v,
            Err(msg) => return Ok(fail(StatusCode::BAD_REQUEST, &msg)),
        },
    };
    let note = match b.note.as_deref() {
        None => existing.note,
        Some(raw) => match eval::normalize_note(raw) {
            Ok(v) => v,
            Err(msg) => return Ok(fail(StatusCode::BAD_REQUEST, &msg)),
        },
    };
    let enabled = b.enabled.unwrap_or(existing.enabled);

    let Some(updated) = store::update_alert(
        ctx,
        id,
        UpdateAlert {
            direction,
            target_px,
            mode,
            cooldown_min,
            note: &note,
            enabled,
            disabled_reason: match b.enabled {
                Some(true) => None,
                Some(false) => Some("manual"),
                None => existing.disabled_reason.as_deref(),
            },
            now_ms: ctx.now_ms(),
        },
    )
    .await?
    else {
        return Ok(fail(StatusCode::NOT_FOUND, "price alert not found"));
    };
    engine.reload_locked(ctx, guard).await?;
    let (prices, _, _) = engine.snapshot(ctx.now_ms());
    Ok(Json(enrich_alert(&updated, &prices)).into_response())
}

async fn delete_handler(ctx: &Ctx, engine: &Engine, id: i64) -> anyhow::Result<Response> {
    let guard = engine.state_lock.lock().await;
    let removed = store::delete_alert(ctx, id).await?;
    if !removed {
        return Ok(fail(StatusCode::NOT_FOUND, "price alert not found"));
    }
    engine.reload_locked(ctx, guard).await?;
    Ok(Json(json!({"ok": true})).into_response())
}

async fn clear_history_handler(ctx: &Ctx) -> anyhow::Result<Response> {
    let deleted = store::clear_history(ctx).await?;
    Ok(Json(json!({"deleted": deleted})).into_response())
}
