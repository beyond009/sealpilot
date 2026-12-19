//! `journal.plans`: the plan the owner writes while a position is open (why in, where the stop and the target
//! are).
//!
//! - Storage: the app's `position_plans` table, adopted in place (`[storage] adopt`), keyed like the monitor's
//!   records by account, base, direction and the live position's open time.
//! - Routes (`/api/p/journal.plans/`, the owner's session): `GET|PUT /plans`. The app keeps the old address
//!   (`/api/plans`) as an alias.
//! - Service: `plans:journal` ([`PlanStore`]), read by the kernel's journal facade (`ctx.journal().plans()` and
//!   the planned stops in `ctx.journal().stops()`). Plugins never get it directly.
//! - Events: `plan.saved@1` after every save; answers `trade.stop_price@1` at prio 20 with the planned stop of
//!   the position the trade came from (same account, asset and direction, opened within 3 minutes, the closest
//!   wins). `journal.notes` answers first (prio 10), so a stop written in the trade's note wins.
//! - Browser part: the plan editor in an open position's row on the live page (`live.position`).

use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use sealpilot_kernel::events::{stop_price_prio, Dir, PlanSaved, TradeStopPrice};
use sealpilot_kernel::{BoxFuture, Ctx, Manifest, PlanRecord, PlanStore, Plugin, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub const ID: &str = "journal.plans";
pub const MAX_PLAN_CHARS: usize = 4000;
/// How far apart a plan's open time and a trade's may be and still match: the plan is keyed by the live
/// position's open time, the trade by its first fill. The same window the trades page and the AI tools use.
pub const MATCH_MS: i64 = 3 * 60_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PositionPlan {
    pub account_id: i64,
    #[serde(default)]
    pub inst: String,
    pub base: String,
    pub dir: String,
    pub opened_ms: i64,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub stop: Option<f64>,
    #[serde(default)]
    pub target: Option<f64>,
    #[serde(default)]
    pub updated_at: i64,
}

pub struct PlansPlugin;

sealpilot_kernel::builtin!(|| Box::new(PlansPlugin));

/// The constructor, for test kernels that list their plugins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(PlansPlugin)
}

impl Plugin for PlansPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let store = Arc::new(Store { ctx: ctx.clone() });
            ctx.provide::<dyn PlanStore>("journal", store.clone())?;
            ctx.answer::<TradeStopPrice>(stop_price_prio::PLANS, |ctx, q| {
                Box::pin(async move { Store { ctx }.stop_of(&q).await })
            })?;
            ctx.route(
                Router::new()
                    .route("/plans", get(list).put(put))
                    .with_state(store),
            )?;
            Ok(())
        })
    }
}

/// A refusal or failure as the app's API answers it: `{"error": …}`.
pub struct Fail(StatusCode, String);

impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Fail {
        tracing::error!(plugin = ID, error = %e, "position plans");
        Fail(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into())
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

type Res<T> = std::result::Result<Json<T>, Fail>;

fn plan_of(r: &Map<String, Value>) -> PositionPlan {
    let s = |k: &str| {
        r.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    PositionPlan {
        account_id: r.get("account_id").and_then(Value::as_i64).unwrap_or(0),
        inst: s("inst"),
        base: s("base"),
        dir: s("dir"),
        opened_ms: r.get("opened_ms").and_then(Value::as_i64).unwrap_or(0),
        reason: s("reason"),
        stop: r.get("stop").and_then(Value::as_f64),
        target: r.get("target").and_then(Value::as_f64),
        updated_at: r.get("updated_at").and_then(Value::as_i64).unwrap_or(0),
    }
}

fn dir_of(d: &str) -> Option<Dir> {
    match d {
        "long" => Some(Dir::Long),
        "short" => Some(Dir::Short),
        _ => None,
    }
}

/// The `plans:journal` service and the routes, over the adopted table.
pub struct Store {
    ctx: Ctx,
}

impl Store {
    /// Every plan, newest position first.
    pub async fn all(&self) -> Result<Vec<PositionPlan>> {
        let rows = self
            .ctx
            .db()
            .fetch_all(
                "SELECT account_id, inst, base, dir, opened_ms, reason, stop, target, updated_at FROM position_plans ORDER BY opened_ms DESC",
                &[],
            )
            .await?;
        Ok(rows.iter().map(plan_of).collect())
    }

    /// The planned stop for a trade: the plan of the same account, asset and direction whose open time is
    /// closest to the trade's, within [`MATCH_MS`]. `None` without the asset and direction (an older asker), or
    /// with no such plan or no stop in it.
    pub async fn stop_of(&self, q: &TradeStopPrice) -> Option<f64> {
        let (Some(base), Some(dir)) = (q.base.as_deref(), q.dir) else {
            return None;
        };
        let dir = match dir {
            Dir::Long => "long",
            Dir::Short => "short",
        };
        let rows = self
            .ctx
            .db()
            .fetch_all(
                "SELECT opened_ms, stop FROM position_plans WHERE account_id = ? AND base = ? AND dir = ? \
                 AND stop > 0 AND opened_ms BETWEEN ? AND ?",
                &[
                    json!(q.account),
                    json!(base),
                    json!(dir),
                    json!(q.opened_ms.saturating_sub(MATCH_MS)),
                    json!(q.opened_ms.saturating_add(MATCH_MS)),
                ],
            )
            .await
            .map_err(|e| tracing::warn!(plugin = ID, error = %e, "planned stop not read"))
            .ok()?;
        rows.iter()
            .filter_map(|r| {
                let at = r.get("opened_ms")?.as_i64()?;
                let stop = r
                    .get("stop")?
                    .as_f64()
                    .filter(|s| s.is_finite() && *s > 0.0)?;
                Some(((at - q.opened_ms).abs(), stop))
            })
            .min_by_key(|(d, _)| *d)
            .map(|(_, stop)| stop)
    }

    async fn saved(&self, p: &PositionPlan, removed: bool) {
        let Some(dir) = dir_of(&p.dir) else {
            return;
        };
        let ev = PlanSaved {
            account: p.account_id,
            base: p.base.clone(),
            dir,
            opened_ms: p.opened_ms,
            removed,
        };
        if let Err(e) = self.ctx.emit(ev).await {
            tracing::warn!(plugin = ID, error = %e, "plan.saved not emitted");
        }
    }

    /// Saves a position's plan; an empty one (no reason, stop or target) is removed.
    pub async fn put(&self, p: PositionPlan) -> std::result::Result<Option<PositionPlan>, Fail> {
        let bad = |m: &str| Err(Fail(StatusCode::BAD_REQUEST, m.to_string()));
        if p.base.is_empty() || p.base.len() > 40 || dir_of(&p.dir).is_none() {
            return bad("bad position");
        }
        if p.reason.chars().count() > MAX_PLAN_CHARS {
            return bad(&format!("a plan holds at most {MAX_PLAN_CHARS} characters"));
        }
        let wrong = |x: Option<f64>| x.is_some_and(|v| !v.is_finite() || v <= 0.0);
        if wrong(p.stop) || wrong(p.target) {
            return bad("stop and target are prices above zero");
        }
        let exists = self
            .ctx
            .accounts()
            .list()
            .await?
            .iter()
            .any(|a| a.id == p.account_id);
        if !exists {
            return Err(Fail(StatusCode::NOT_FOUND, "no such account".into()));
        }
        let reason = p.reason.trim_end().to_string();
        if reason.trim().is_empty() && p.stop.is_none() && p.target.is_none() {
            self.ctx
                .db()
                .execute(
                    "DELETE FROM position_plans WHERE account_id = ? AND base = ? AND dir = ? AND opened_ms = ?",
                    &[json!(p.account_id), json!(p.base), json!(p.dir), json!(p.opened_ms)],
                )
                .await?;
            self.saved(&p, true).await;
            return Ok(None);
        }
        let saved = PositionPlan {
            reason,
            updated_at: chrono::Utc::now().timestamp_millis(),
            ..p
        };
        self.ctx
            .db()
            .execute(
                "INSERT INTO position_plans (account_id, inst, base, dir, opened_ms, reason, stop, target, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (account_id, base, dir, opened_ms) DO UPDATE SET inst = excluded.inst, reason = excluded.reason, \
                 stop = excluded.stop, target = excluded.target, updated_at = excluded.updated_at",
                &[
                    json!(saved.account_id),
                    json!(saved.inst),
                    json!(saved.base),
                    json!(saved.dir),
                    json!(saved.opened_ms),
                    json!(saved.reason),
                    json!(saved.stop),
                    json!(saved.target),
                    json!(saved.updated_at),
                ],
            )
            .await?;
        self.saved(&saved, false).await;
        Ok(Some(saved))
    }
}

#[async_trait]
impl PlanStore for Store {
    async fn plans(&self) -> Result<Vec<PlanRecord>> {
        Ok(self
            .all()
            .await?
            .into_iter()
            .filter_map(|p| {
                Some(PlanRecord {
                    dir: dir_of(&p.dir)?,
                    account: p.account_id,
                    inst: p.inst,
                    base: p.base,
                    opened_ms: p.opened_ms,
                    reason: p.reason,
                    stop: p.stop,
                    target: p.target,
                    updated_at: p.updated_at,
                })
            })
            .collect())
    }
}

type St = State<Arc<Store>>;

async fn list(State(s): St) -> Res<Vec<PositionPlan>> {
    Ok(Json(s.all().await?))
}

async fn put(State(s): St, Json(p): Json<PositionPlan>) -> Res<Option<PositionPlan>> {
    Ok(Json(s.put(p).await?))
}

sealpilot_kernel::assert_manifest!("plugin.toml");

#[cfg(test)]
mod tests;
