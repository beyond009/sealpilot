//! `sealpilot.pnl-calendar`: daily realized PnL calendar and yearly heatmap.
//!
//! - Routes under `/api/p/sealpilot.pnl-calendar/`:
//!   - `GET /calendar?tz=&account=` — daily summaries, available years, date range and plugin config.
//!   - `GET /day?date=YYYY-MM-DD&tz=&account=` — that day's summary and closed trades (newest close first).
//! - UI: `nav.page` (`calendar`, mounted at `#calendar` in the Review group) and `dashboard.card`
//!   (`pnl_calendar`, toggleable via `show_on_dashboard`).

pub mod calc;

use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use schemars::JsonSchema;
use sealpilot_core::{RuleSettings, Trip};
use sealpilot_kernel::{BoxFuture, Ctx, Locale, Manifest, Plugin, Result, TradeQuery};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const ID: &str = "sealpilot.pnl-calendar";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WeekStart {
    #[default]
    Monday,
    Sunday,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DefaultView {
    #[default]
    Month,
    Year,
}

/// Settings shown on the Plugins page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(title = "PnL calendar")]
pub struct Config {
    #[schemars(title = "Week starts on")]
    #[schemars(extend("x-i18n" = {
        "zh": {"title": "每周起始日", "description": "月历网格与年度热力图从周一还是周日开始。"},
        "en": {"title": "Week starts on", "description": "Whether the monthly grid and yearly heatmap start on Monday or Sunday."}
    }))]
    pub week_starts_on: WeekStart,
    #[schemars(title = "Default view")]
    #[schemars(extend("x-i18n" = {
        "zh": {"title": "默认视图", "description": "打开盈亏日历时默认显示月历还是年度热力图。"},
        "en": {"title": "Default view", "description": "Open the calendar on the monthly grid or the yearly heatmap."}
    }))]
    pub default_view: DefaultView,
    #[schemars(title = "Show on dashboard")]
    #[schemars(extend("x-i18n" = {
        "zh": {"title": "在面板页显示", "description": "关闭后仅保留侧边栏的独立盈亏日历页面。"},
        "en": {"title": "Show on dashboard", "description": "When off, the calendar is only on its own sidebar page."}
    }))]
    pub show_on_dashboard: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            week_starts_on: WeekStart::Monday,
            default_view: DefaultView::Month,
            show_on_dashboard: true,
        }
    }
}

pub struct PnlCalendarPlugin;

sealpilot_kernel::builtin!(|| Box::new(PnlCalendarPlugin));

/// Makes sure this crate is linked, so its `BUILTIN` entry exists. Call once at start-up.
pub fn link() -> usize {
    let ctor: fn() -> Box<dyn Plugin> = plugin;
    std::hint::black_box(ctor);
    1
}

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(PnlCalendarPlugin)
}

impl Plugin for PnlCalendarPlugin {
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
            ctx.route(routes(&ctx, cfg))?;
            Ok(())
        })
    }
}

#[derive(Debug, Deserialize)]
struct CalendarQuery {
    tz: Option<i32>,
    account: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct DayQuery {
    date: String,
    tz: Option<i32>,
    account: Option<i64>,
}

fn routes(ctx: &Ctx, cfg: Config) -> Router<()> {
    let c1 = ctx.clone();
    let c2 = ctx.clone();
    let cfg_out = cfg;
    Router::new()
        .route(
            "/calendar",
            get(move |Query(q): Query<CalendarQuery>| {
                let ctx = c1.clone();
                let cfg = cfg_out.clone();
                async move {
                    calendar_handler(&ctx, &cfg, q)
                        .await
                        .unwrap_or_else(internal)
                }
            }),
        )
        .route(
            "/day",
            get(move |Query(q): Query<DayQuery>| {
                let ctx = c2.clone();
                async move { day_handler(&ctx, q).await.unwrap_or_else(internal) }
            }),
        )
}

fn fail(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({"error": msg}))).into_response()
}

fn internal(e: anyhow::Error) -> Response {
    tracing::warn!(plugin = ID, "pnl-calendar route: {e:#}");
    fail(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
}

async fn resolve_tz(ctx: &Ctx, param: Option<i32>) -> i32 {
    let raw = match param {
        Some(v) => v,
        None => match ctx.get::<dyn Locale>() {
            Some(loc) => loc.tz_offset_min().await,
            None => 0,
        },
    };
    raw.clamp(-14 * 60, 14 * 60)
}

async fn load_trips(ctx: &Ctx, account: Option<i64>) -> Result<Vec<(i64, Trip)>> {
    let q = TradeQuery {
        accounts: account.into_iter().collect(),
        ..Default::default()
    };
    let rows = ctx.trades().trips_json(q).await?;
    Ok(rows
        .into_iter()
        .filter_map(|(a, v)| serde_json::from_value::<Trip>(v).ok().map(|t| (a, t)))
        .collect())
}

async fn load_rules(ctx: &Ctx) -> RuleSettings {
    match ctx.journal().rules().await {
        Ok(v) => serde_json::from_value(v).unwrap_or_default(),
        Err(e) => {
            tracing::warn!(plugin = ID, "reading rules for calendar tags: {e:#}");
            RuleSettings::default()
        }
    }
}

async fn calendar_handler(ctx: &Ctx, cfg: &Config, q: CalendarQuery) -> anyhow::Result<Response> {
    let tz = resolve_tz(ctx, q.tz).await;
    let trips = load_trips(ctx, q.account).await?;
    let rules = load_rules(ctx).await;
    let pairs: Vec<(i64, &Trip)> = trips.iter().map(|(a, t)| (*a, t)).collect();
    let cal = calc::build_calendar(&pairs, &rules, tz);
    Ok(Json(json!({
        "tz": cal.tz,
        "min_date": cal.min_date,
        "max_date": cal.max_date,
        "years": cal.years,
        "days": cal.days,
        "config": cfg,
    }))
    .into_response())
}

async fn day_handler(ctx: &Ctx, q: DayQuery) -> anyhow::Result<Response> {
    if !calc::is_valid_ymd(&q.date) {
        return Ok(fail(
            StatusCode::BAD_REQUEST,
            "invalid date; expected YYYY-MM-DD",
        ));
    }
    let tz = resolve_tz(ctx, q.tz).await;
    let trips = load_trips(ctx, q.account).await?;
    let rules = load_rules(ctx).await;
    let pairs: Vec<(i64, &Trip)> = trips.iter().map(|(a, t)| (*a, t)).collect();
    let detail = calc::build_day_detail(&pairs, &rules, tz, &q.date);
    Ok(Json(detail).into_response())
}
