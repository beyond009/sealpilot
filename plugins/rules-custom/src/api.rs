//! The owner's routes under `/api/p/rules.custom/` (the custom-rules card on the Rules page uses them; the app's
//! old `/api/custom-rules` paths forward here):
//!
//! | Route | |
//! |---|---|
//! | `GET /rules`, `POST /rules` | list; create (`{source, enabled}`) |
//! | `PUT /rules/{id}`, `DELETE /rules/{id}` | edit (`{source?, enabled?, reset_state?}`); delete |
//! | `POST /test` | the replay test (`{source, days}`), see [`crate::replay`] |
//! | `GET /spec` | docs/custom-rules.md, for the owner's AI |
//!
//! A rule's source is loaded in the sandbox before it is stored, which checks it and gives its name.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use sealpilot_kernel::events::LivePass;
use sealpilot_kernel::Ctx;
use sealpilot_rules::RuleSettings;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::jsctx::{side, CtxAccount, CtxPosition};
use crate::replay::{test_blocking, LiveParts, TestResult};
use crate::sandbox::{cut, Engine, Meta};
use crate::{ctx_accounts, load_trades, pass_parts, ID};

pub const SPEC: &str = include_str!("../../../docs/custom-rules.md");
/// Most rules one owner keeps.
pub const MAX_RULES: i64 = 50;
/// Closed trades the replay test sees (the most recent).
pub const TEST_TRADES: usize = 20_000;

/// What the routes share: the plugin's context, the last pass it heard (for the test's "now"), one replay at a
/// time.
pub struct Api {
    pub ctx: Ctx,
    pub last: Arc<std::sync::Mutex<Option<LivePass>>>,
    pub replay: tokio::sync::Mutex<()>,
}

pub fn router(api: Arc<Api>) -> Router {
    Router::new()
        .route("/rules", get(list).post(create))
        .route("/rules/{id}", put(update).delete(remove))
        .route("/test", post(test))
        .route("/spec", get(spec))
        .with_state(api)
}

/// A refusal or failure as the app's API answers it: `{"error": …}`.
#[derive(Debug)]
pub struct Fail(pub StatusCode, pub String);

impl Fail {
    fn bad(msg: impl Into<String>) -> Fail {
        Fail(StatusCode::BAD_REQUEST, msg.into())
    }
}

impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Fail {
        tracing::error!(plugin = ID, error = %e, "custom rules");
        Fail(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into())
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

type Res<T> = std::result::Result<Json<T>, Fail>;
type St = State<Arc<Api>>;

/// A stored rule as the card shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleView {
    pub id: i64,
    pub name: String,
    pub source: String,
    pub enabled: bool,
    pub last_error: Option<String>,
    pub last_run_at: Option<i64>,
    pub failures: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

const SELECT: &str = "SELECT id, name, source, enabled, last_error, last_run_at, failures, created_at, updated_at FROM custom_rules";

fn view_of(r: &Map<String, Value>) -> RuleView {
    let int = |k: &str| r.get(k).and_then(Value::as_i64);
    let text = |k: &str| r.get(k).and_then(Value::as_str).map(str::to_string);
    RuleView {
        id: int("id").unwrap_or(0),
        name: text("name").unwrap_or_default(),
        source: text("source").unwrap_or_default(),
        enabled: r
            .get("enabled")
            .map(|v| v.as_i64().map(|n| n != 0).or(v.as_bool()).unwrap_or(false))
            .unwrap_or(false),
        last_error: text("last_error"),
        last_run_at: int("last_run_at"),
        failures: int("failures").unwrap_or(0),
        created_at: int("created_at").unwrap_or(0),
        updated_at: int("updated_at").unwrap_or(0),
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Loads the source to check it and read its name.
async fn meta_of(source: String) -> std::result::Result<Meta, Fail> {
    let m = tokio::task::spawn_blocking(move || Engine::load(&source).map(|e| e.meta))
        .await
        .map_err(|_| Fail(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into()))?
        .map_err(Fail::bad)?;
    if m.name.is_empty() {
        return Err(Fail::bad(
            "give the rule a name: export default { name: \"…\", check(ctx) { … } }",
        ));
    }
    Ok(m)
}

async fn one(ctx: &Ctx, id: i64) -> std::result::Result<RuleView, Fail> {
    ctx.db()
        .fetch_optional(&format!("{SELECT} WHERE id = ?"), &[json!(id)])
        .await?
        .map(|r| view_of(&r))
        .ok_or_else(|| Fail(StatusCode::NOT_FOUND, "no such rule".into()))
}

async fn list(State(a): St) -> Res<Vec<RuleView>> {
    let rows = a
        .ctx
        .db()
        .fetch_all(&format!("{SELECT} ORDER BY id"), &[])
        .await?;
    Ok(Json(rows.iter().map(view_of).collect()))
}

#[derive(Debug, Deserialize)]
pub struct NewRule {
    source: String,
    #[serde(default)]
    enabled: bool,
}

async fn create(State(a): St, Json(n): Json<NewRule>) -> Res<RuleView> {
    let count = a
        .ctx
        .db()
        .fetch_optional("SELECT COUNT(*) AS n FROM custom_rules", &[])
        .await?
        .and_then(|r| r.get("n").and_then(Value::as_i64))
        .unwrap_or(0);
    if count >= MAX_RULES {
        return Err(Fail::bad(format!("at most {MAX_RULES} rules")));
    }
    let m = meta_of(n.source.clone()).await?;
    let now = now_ms();
    let id = a
        .ctx
        .db()
        .fetch_optional(
            "INSERT INTO custom_rules (name, source, enabled, created_at, updated_at) VALUES (?, ?, ?, ?, ?) RETURNING id",
            &[json!(cut(&m.name, 80)), json!(n.source), json!(n.enabled), json!(now), json!(now)],
        )
        .await?
        .and_then(|r| r.get("id").and_then(Value::as_i64))
        .ok_or_else(|| anyhow::anyhow!("no id after insert"))?;
    Ok(Json(one(&a.ctx, id).await?))
}

#[derive(Debug, Deserialize)]
pub struct RulePatch {
    source: Option<String>,
    enabled: Option<bool>,
    /// Forget what the rule remembered (ctx.state).
    #[serde(default)]
    reset_state: bool,
}

async fn update(State(a): St, Path(id): Path<i64>, Json(p): Json<RulePatch>) -> Res<RuleView> {
    one(&a.ctx, id).await?;
    let now = now_ms();
    let db = a.ctx.db();
    if let Some(src) = p.source {
        let m = meta_of(src.clone()).await?;
        db.execute(
            "UPDATE custom_rules SET name = ?, source = ?, failures = 0, last_error = NULL, updated_at = ? WHERE id = ?",
            &[json!(cut(&m.name, 80)), json!(src), json!(now), json!(id)],
        )
        .await?;
    }
    if let Some(on) = p.enabled {
        db.execute(
            "UPDATE custom_rules SET enabled = ?, failures = CASE WHEN ? THEN 0 ELSE failures END, updated_at = ? WHERE id = ?",
            &[json!(on), json!(on), json!(now), json!(id)],
        )
        .await?;
    }
    if p.reset_state {
        db.execute(
            "UPDATE custom_rules SET state = '{}' WHERE id = ?",
            &[json!(id)],
        )
        .await?;
    }
    Ok(Json(one(&a.ctx, id).await?))
}

async fn remove(State(a): St, Path(id): Path<i64>) -> std::result::Result<StatusCode, Fail> {
    a.ctx
        .db()
        .execute("DELETE FROM custom_rules WHERE id = ?", &[json!(id)])
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
pub struct TestRequest {
    source: String,
    #[serde(default = "default_days")]
    days: i64,
}

fn default_days() -> i64 {
    90
}

/// The accounts as they are now: the last pass this plugin heard, else the monitor's last view (no stops or
/// orders in it), else none (the monitor has not run yet).
async fn live_now(a: &Api, accounts: &[CtxAccount]) -> anyhow::Result<Option<LiveParts>> {
    let last = a.last.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(p) = last {
        let (positions, stops, orders) = pass_parts(&p, accounts);
        return Ok(Some((positions, stops, orders, p.day_pnl.clone())));
    }
    let Some(v) = a.ctx.journal().live().await? else {
        return Ok(None);
    };
    let label = |id: i64| {
        accounts
            .iter()
            .find(|x| x.id == id)
            .map(|x| x.label.clone())
            .unwrap_or_default()
    };
    let positions = v
        .positions
        .iter()
        .filter(|p| p.closed_ms.is_none())
        .map(|p| CtxPosition {
            account: p.account,
            account_label: label(p.account),
            symbol: p.inst.clone(),
            base: p.base.clone(),
            side: side(crate::dir_of(p.dir)),
            qty: p.qty,
            entry: p.entry,
            mark: Some(p.mark),
            upl: Some(p.upl),
            notional: p.notional,
            leverage: p.leverage,
            liq_price: None,
            opened_at: p.opened_ms,
            max_qty: p.qty,
            max_notional: p.max_notional,
            stop_covered: Some(p.stop_frac),
            stop_loss: Some(p.stop_loss),
        })
        .collect();
    Ok(Some((
        positions,
        Vec::new(),
        Vec::new(),
        v.day_pnl.into_iter().collect(),
    )))
}

async fn test(State(a): St, Json(q): Json<TestRequest>) -> Res<TestResult> {
    let _one = a.replay.try_lock().map_err(|_| {
        Fail(
            StatusCode::TOO_MANY_REQUESTS,
            "another test is running; try again in a moment".into(),
        )
    })?;
    let rules: RuleSettings =
        serde_json::from_value(a.ctx.journal().rules().await?).unwrap_or_default();
    let accounts = ctx_accounts(&a.ctx).await?;
    let trades = load_trades(&a.ctx, &accounts, TEST_TRADES).await?;
    let live = live_now(&a, &accounts).await?;
    let days = q.days.clamp(1, 3650);
    let now = now_ms();
    let r = tokio::task::spawn_blocking(move || {
        test_blocking(&q.source, days, now, &rules, &accounts, &trades, live)
    })
    .await
    .map_err(|_| Fail(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into()))?
    .map_err(Fail::bad)?;
    Ok(Json(r))
}

async fn spec() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
        SPEC,
    )
}
