//! `sealpilot.trial`: trial periods and their scorecard.
//!
//! - Storage: the app's `trial_periods` and `trip_stop_cover`, adopted in place; the plugin's own table numbers
//!   broken rules (`p_sealpilot_trial__broken`).
//! - Routes under `/api/p/sealpilot.trial/` (the old `/api/trial` shapes): `GET/POST /trial`,
//!   `GET/PUT/DELETE /trial/{id}`, `POST /trial/{id}/end`.
//! - Events, instead of the monitor calling in:
//!   - `live.pass@1`: stop timing of the positions that went flat (`trip_stop_cover`), and the equity floor;
//!   - `account.event@1`: a balance change checks the equity floor sooner;
//!   - `rule.broken@1`: remembers broken trial rules, so `alert.render@1` can number them;
//!   - `trade.closed@1`: closes the period as soon as its trade count is reached.
//! - The equity-floor alert goes out as `rule.broken@1` (`equity_floor`, severity breach).
//! - Service `report-section:trial`: the trial's line in the daily report.
//! - Service `bench` (optional): the random-entry comparison; the trial asks it for its counted trades.
//!
//! Everything that decides something is a pure function in [`logic`] or [`sealpilot_core::trial`].

pub mod logic;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use logic::{Floor, Period, Seen};
use sealpilot_core::settings::RuleSettings;
use sealpilot_core::stats::{trip_row, TripRow};
use sealpilot_core::trial::{
    counted, score, Bench, CoverRecord, Scorecard, StopCover, TrialSettings,
};
use sealpilot_core::{Dir, Trip};
use sealpilot_kernel::events::{
    AccountEvent, AlertRender, LivePass, RuleBroken, Severity, TradeClosed,
};
use sealpilot_kernel::exchange::{ExchangeAccount, StreamEvent};
use sealpilot_kernel::{
    AlertQuery, BoxFuture, Ctx, ExchangeAdapter, Manifest, Migration, Plugin, ReportSection,
    Result, TradeBench, TradeQuery,
};
use serde::Deserialize;
use serde_json::{json, Value};

pub const ID: &str = "sealpilot.trial";
/// Where the trial's line goes in the daily report (the journal line is 10).
pub const REPORT_ORDER: i32 = 20;

pub struct TrialPlugin;

sealpilot_kernel::builtin!(|| Box::new(TrialPlugin));

/// Makes sure this crate is linked, so its `BUILTIN` entry exists. Call once at start-up.
pub fn link() -> usize {
    let ctor: fn() -> Box<dyn Plugin> = plugin;
    std::hint::black_box(ctor);
    1
}

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(TrialPlugin)
}

fn migrations(prefix: &str) -> Vec<Migration> {
    vec![Migration::new(
        1,
        "broken",
        format!(
            "CREATE TABLE {prefix}broken (id INTEGER PRIMARY KEY, alert_key TEXT NOT NULL, rule TEXT NOT NULL, \
             account INTEGER NOT NULL, first_ts INTEGER NOT NULL);\n\
             CREATE UNIQUE INDEX {prefix}broken_key ON {prefix}broken (alert_key);"
        ),
    )]
}

impl Plugin for TrialPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            ctx.db().migrate(&migrations(ctx.db().prefix())).await?;
            if let Err(e) = backfill(&ctx).await {
                tracing::warn!(plugin = ID, "numbering earlier broken rules: {e:#}");
            }
            ctx.route(routes(&ctx))?;
            let section: Arc<dyn ReportSection> = Arc::new(Section { ctx: ctx.clone() });
            ctx.provide::<dyn ReportSection>("trial", section)?;
            ctx.on::<LivePass>(|ctx, pass| {
                Box::pin(async move {
                    on_pass(&ctx, &pass).await;
                })
            })?;
            ctx.on::<AccountEvent>(|ctx, ev| {
                Box::pin(async move {
                    if matches!(ev.event, StreamEvent::AccountChanged) {
                        check_floor(&ctx, ev.ts).await;
                    }
                })
            })?;
            ctx.on::<RuleBroken>(|ctx, ev| {
                Box::pin(async move {
                    if let Some(k) = &ev.alert_key {
                        let ts = ev.ts.unwrap_or_else(|| ctx.now_ms());
                        if let Err(e) = remember(&ctx, k, &ev.rule_id, ev.account, ts).await {
                            tracing::warn!(plugin = ID, "remembering a broken rule: {e:#}");
                        }
                    }
                })
            })?;
            ctx.on::<TradeClosed>(|ctx, _| {
                Box::pin(async move {
                    if let Err(e) = refresh(&ctx).await {
                        tracing::warn!(plugin = ID, "trial after a close: {e:#}");
                    }
                })
            })?;
            ctx.waterfall::<AlertRender>(0, |ctx, mut v, next| {
                Box::pin(async move {
                    if let Some(n) = number(&ctx, &v.context).await {
                        v.text = logic::with_count(&v.text, n, &v.lang);
                    }
                    Ok(next.pass(v))
                })
            })?;
            // A period also ends by date when nothing trades.
            ctx.every(Duration::from_secs(3600), |ctx| {
                Box::pin(async move {
                    if let Err(e) = refresh(&ctx).await {
                        tracing::warn!(plugin = ID, "trial refresh: {e:#}");
                    }
                })
            });
            Ok(())
        })
    }
}

// ---- storage ------------------------------------------------------------------------------------------------

const SELECT: &str = "SELECT id, account_ids, start_ms, end_ms, target_trades, settings, status, created_at, ended_at, final_card FROM trial_periods";

async fn active(ctx: &Ctx) -> Result<Option<Period>> {
    Ok(ctx
        .db()
        .fetch_optional(&format!("{SELECT} WHERE status = 'active'"), &[])
        .await?
        .map(|r| Period::from_row(&r)))
}

async fn by_id(ctx: &Ctx, id: i64) -> Result<Option<Period>> {
    Ok(ctx
        .db()
        .fetch_optional(&format!("{SELECT} WHERE id = ?"), &[json!(id)])
        .await?
        .map(|r| Period::from_row(&r)))
}

/// What the monitor saw of each position's stops.
async fn stop_cover(ctx: &Ctx) -> Result<StopCover> {
    let rows = ctx
        .db()
        .fetch_all(
            "SELECT account_id, base, dir, opened_ms, first_seen, first_full_ms FROM trip_stop_cover",
            &[],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| CoverRecord {
            account: r["account_id"].as_i64().unwrap_or(0),
            base: r["base"].as_str().unwrap_or("").to_string(),
            dir: if r["dir"].as_str() == Some("short") {
                Dir::Short
            } else {
                Dir::Long
            },
            opened_ms: r["opened_ms"].as_i64().unwrap_or(0),
            first_seen: r["first_seen"].as_i64().unwrap_or(0),
            first_full_ms: r["first_full_ms"].as_i64(),
        })
        .collect())
}

async fn record_covers(ctx: &Ctx, covers: &[logic::Cover]) -> Result<()> {
    for c in covers {
        ctx.db()
            .execute(
                "INSERT OR IGNORE INTO trip_stop_cover (account_id, inst, base, dir, opened_ms, first_seen, first_full_ms, closed_ms, first_stop_px) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &[
                    json!(c.account),
                    json!(c.inst),
                    json!(c.base),
                    json!(c.dir),
                    json!(c.opened_ms),
                    json!(c.first_seen),
                    json!(c.first_full_ms),
                    json!(c.closed_ms),
                    json!(c.first_stop_px),
                ],
            )
            .await?;
    }
    Ok(())
}

async fn remember(ctx: &Ctx, key: &str, rule: &str, account: i64, ts: i64) -> Result<()> {
    let p = ctx.db().prefix().to_string();
    // Keep the earliest time a key was seen (an event can arrive after a later reminder was numbered).
    ctx.db()
        .execute(
            &format!("INSERT INTO {p}broken (alert_key, rule, account, first_ts) VALUES (?, ?, ?, ?) ON CONFLICT (alert_key) DO UPDATE SET first_ts = MIN(first_ts, excluded.first_ts)"),
            &[json!(key), json!(rule), json!(account), json!(ts)],
        )
        .await?;
    Ok(())
}

async fn seen(ctx: &Ctx, since: i64) -> Result<Vec<Seen>> {
    let p = ctx.db().prefix().to_string();
    let rows = ctx
        .db()
        .fetch_all(
            &format!("SELECT id, alert_key, first_ts FROM {p}broken WHERE first_ts >= ?"),
            &[json!(since)],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| Seen {
            key: r["alert_key"].as_str().unwrap_or("").to_string(),
            first_ts: r["first_ts"].as_i64().unwrap_or(0),
            id: r["id"].as_i64().unwrap_or(0),
        })
        .collect())
}

/// Alerts sent since the running period started, so a period that ran before the plugin keeps its numbering.
async fn backfill(ctx: &Ctx) -> Result<()> {
    let Some(p) = active(ctx).await? else {
        return Ok(());
    };
    let alerts = ctx
        .journal()
        .alerts(AlertQuery {
            from_ms: Some(p.start_ms),
            exclude_rules: vec!["order".into()],
            limit: Some(10_000),
            ..Default::default()
        })
        .await?;
    for a in alerts {
        remember(ctx, &a.key, &a.rule, a.account.unwrap_or(0), a.ts).await?;
    }
    Ok(())
}

// ---- scoring ------------------------------------------------------------------------------------------------

async fn rules(ctx: &Ctx) -> Result<RuleSettings> {
    Ok(serde_json::from_value(ctx.journal().rules().await?)?)
}

async fn all_trips(ctx: &Ctx) -> Result<Vec<(i64, Trip)>> {
    let rows = ctx.trades().trips_json(TradeQuery::default()).await?;
    Ok(rows
        .into_iter()
        .filter_map(|(a, v)| serde_json::from_value::<Trip>(v).ok().map(|t| (a, t)))
        .collect())
}

/// The benchmark of the counted trades, asking the bench for those it has not worked out. Empty without one.
async fn bench(ctx: &Ctx, keys: &[(i64, String)]) -> Bench {
    let Some(b) = ctx.get::<dyn TradeBench>() else {
        return Bench::new();
    };
    let got = b.results(keys).await.unwrap_or_default();
    let missing: Vec<(i64, String)> = keys
        .iter()
        .filter(|(a, k)| !got.iter().any(|r| r.account == *a && r.key == *k))
        .cloned()
        .collect();
    if !missing.is_empty() {
        if let Err(e) = b.want(&missing).await {
            tracing::warn!(plugin = ID, "asking for benchmarks: {e:#}");
        }
    }
    got.into_iter()
        .map(|r| ((r.account, r.key), r.control))
        .collect()
}

async fn changed_at(ctx: &Ctx) -> Option<i64> {
    ctx.legacy_setting("rule_thresholds_changed_at")
        .ok()?
        .get()
        .await
        .ok()??
        .parse()
        .ok()
}

/// Everything a scorecard is worked out from. Pure scoring happens in [`score_with`].
pub struct Inputs {
    pub trips: Vec<(i64, Trip)>,
    pub cover: StopCover,
    pub bench: Bench,
    pub rules: RuleSettings,
    pub changed_at: Option<i64>,
}

/// The scorecard of a period at `now`, and its counted trades as trade rows (for the trade chart).
pub fn score_with(p: &Period, i: &Inputs, now: i64) -> (Scorecard, Vec<TripRow>) {
    let spec = p.spec();
    let mut c = score(&spec, &i.trips, Some(&i.cover), &i.bench, now, &i.rules);
    c.thresholds.changed_at = i.changed_at;
    let rows = counted(&spec, &i.trips)
        .into_iter()
        .map(|(a, t)| {
            let rules: Vec<&'static str> = c
                .violations
                .iter()
                .filter(|v| v.account == *a && v.key == t.key)
                .map(|v| v.rule)
                .collect();
            trip_row(*a, t, rules)
        })
        .collect();
    (c, rows)
}

async fn inputs(ctx: &Ctx, p: &Period) -> Result<Inputs> {
    let trips = all_trips(ctx).await?;
    let keys: Vec<(i64, String)> = counted(&p.spec(), &trips)
        .into_iter()
        .map(|(a, t)| (*a, t.key.clone()))
        .collect();
    Ok(Inputs {
        cover: stop_cover(ctx).await?,
        bench: bench(ctx, &keys).await,
        rules: rules(ctx).await?,
        changed_at: changed_at(ctx).await,
        trips,
    })
}

async fn card(ctx: &Ctx, p: &Period, now: i64) -> Result<(Scorecard, Vec<TripRow>)> {
    let i = inputs(ctx, p).await?;
    Ok(score_with(p, &i, now))
}

async fn close(ctx: &Ctx, p: &Period, c: &Scorecard, now: i64) -> Result<()> {
    ctx.db()
        .execute(
            "UPDATE trial_periods SET status = 'ended', ended_at = ?, final_card = ? WHERE id = ? AND status = 'active'",
            &[json!(now), json!(serde_json::to_string(c)?), json!(p.id)],
        )
        .await?;
    Ok(())
}

/// Closes the running period if its date or trade count is reached. Returns it scored while it runs.
async fn refresh(ctx: &Ctx) -> Result<Option<(Period, Scorecard, Vec<TripRow>)>> {
    let Some(p) = active(ctx).await? else {
        return Ok(None);
    };
    let now = ctx.now_ms();
    let (c, rows) = card(ctx, &p, now).await?;
    if c.finished {
        close(ctx, &p, &c, now).await?;
        return Ok(None);
    }
    Ok(Some((p, c, rows)))
}

// ---- events -------------------------------------------------------------------------------------------------

async fn on_pass(ctx: &Ctx, pass: &LivePass) {
    if !pass.closed.is_empty() {
        let covers = logic::covers(&pass.closed, pass.ts);
        if let Err(e) = record_covers(ctx, &covers).await {
            tracing::warn!(plugin = ID, "recording stop timing: {e:#}");
        }
    }
    check_floor(ctx, pass.ts).await;
}

/// The equity floor: total equity of the period's accounts, read at most once a minute. Alerts through
/// `rule.broken@1`, again every reminder interval while equity stays at or below the floor.
async fn check_floor(ctx: &Ctx, now: i64) {
    if let Err(e) = floor_pass(ctx, now).await {
        tracing::warn!(plugin = ID, "equity floor: {e:#}");
    }
}

async fn floor_pass(ctx: &Ctx, now: i64) -> Result<()> {
    let Some(p) = active(ctx).await? else {
        return Ok(());
    };
    let spec = p.spec();
    let Some(floor) = spec.settings.equity_floor_usd else {
        return Ok(());
    };
    let kv = ctx.kv();
    let last: Option<i64> = kv.get("floor_checked").await?;
    if last.is_some_and(|t| now - t < logic::FLOOR_EVERY_MS) {
        return Ok(());
    }
    kv.set("floor_checked", &now).await?;
    let remind = (rules(ctx).await?.remind_min * 60_000.0) as i64;
    for a in ctx.accounts().list().await? {
        if !(spec.accounts.is_empty() || spec.accounts.contains(&a.id)) {
            continue;
        }
        let Some(ex) = ctx.get_named::<dyn ExchangeAdapter>(&a.exchange) else {
            continue;
        };
        let acc = ExchangeAccount {
            id: a.id,
            exchange: a.exchange.clone(),
            kind: a.kind.clone(),
        };
        let equity = match ex.equity(&acc).await {
            Ok(Some(e)) => e,
            Ok(None) => continue,
            Err(e) => {
                tracing::warn!(plugin = ID, "reading the equity of account {}: {e:#}", a.id);
                continue;
            }
        };
        let sent_key = format!("floor_sent/{}", a.id);
        let sent: Option<i64> = kv.get(&sent_key).await?;
        match logic::floor(equity, floor, sent, now, remind) {
            Floor::Clear => {
                kv.delete(&sent_key).await?;
            }
            Floor::Quiet => {}
            Floor::Alert => {
                kv.set(&sent_key, &now).await?;
                let message = sealpilot_core::live::Message::EquityFloor {
                    account: a.label.clone(),
                    equity,
                    floor,
                };
                ctx.emit(RuleBroken {
                    account: a.id,
                    key: None,
                    rule_id: "equity_floor".into(),
                    severity: Severity::Breach,
                    message: sealpilot_core::live::render(&message, "en"),
                    alert_key: Some(format!("equity_floor|{}", a.id)),
                    ts: Some(now),
                    detail: serde_json::to_value(&message).ok(),
                    msg_key: Some("equity_floor".into()),
                    params: Some(serde_json::json!({ "equity": equity, "floor": floor })),
                    test: false,
                })
                .await?;
            }
        }
    }
    Ok(())
}

/// The number of a broken trial rule for `alert.render@1` (context `{key, ts, rule?, account?}`).
async fn number(ctx: &Ctx, context: &Value) -> Option<usize> {
    let key = context.get("key")?.as_str()?;
    let ts = context
        .get("ts")
        .and_then(Value::as_i64)
        .unwrap_or_else(|| ctx.now_ms());
    let p = active(ctx).await.ok()??;
    let spec = p.spec();
    if !logic::in_period(&spec, key) {
        return None;
    }
    let rule = context
        .get("rule")
        .and_then(Value::as_str)
        .unwrap_or_else(|| key.split('|').next().unwrap_or(""));
    let account = logic::key_parts(key).map(|(a, _)| a).unwrap_or(0);
    // Record first: whichever of the listener and the waterfall runs first, both see the same row.
    let before = seen(ctx, 0).await.ok()?;
    let mine = before.iter().find(|s| s.key == key).cloned();
    if mine.as_ref().is_some_and(|m| m.first_ts < ts) {
        return None;
    }
    remember(ctx, key, rule, account, ts).await.ok()?;
    let all = seen(ctx, 0).await.ok()?;
    logic::nth(&spec, &all, key, ts)
}

// ---- report -------------------------------------------------------------------------------------------------

struct Section {
    ctx: Ctx,
}

#[async_trait]
impl ReportSection for Section {
    fn order(&self) -> i32 {
        REPORT_ORDER
    }

    async fn section(&self, _now_ms: i64, lang: &str) -> Option<String> {
        match refresh(&self.ctx).await {
            Ok(Some((p, c, _))) => Some(logic::report_line(p.end_ms, &c, lang)),
            Ok(None) => None,
            Err(e) => {
                tracing::warn!(plugin = ID, "trial report line: {e:#}");
                None
            }
        }
    }
}

// ---- HTTP ---------------------------------------------------------------------------------------------------

fn fail(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({"error": msg}))).into_response()
}

fn internal(e: anyhow::Error) -> Response {
    tracing::warn!(plugin = ID, "trial route: {e:#}");
    fail(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
}

fn invalid(p: Vec<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error": "invalid trial period", "details": p})),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct NewTrial {
    start_ms: i64,
    end_ms: i64,
    target_trades: u32,
    #[serde(default)]
    accounts: Vec<i64>,
    #[serde(default)]
    settings: TrialSettings,
}

#[derive(Debug, Deserialize)]
struct TrialPatch {
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    target_trades: Option<u32>,
    accounts: Option<Vec<i64>>,
    settings: Option<TrialSettings>,
}

fn routes(ctx: &Ctx) -> Router<()> {
    let c = |ctx: &Ctx| ctx.clone();
    let (c1, c2, c3, c4, c5, c6, c7) = (c(ctx), c(ctx), c(ctx), c(ctx), c(ctx), c(ctx), c(ctx));
    Router::new()
        .route(
            "/trial",
            get(move || {
                let ctx = c1.clone();
                async move { overview(&ctx).await.unwrap_or_else(internal) }
            })
            .post(move |Json(n): Json<NewTrial>| {
                let ctx = c2.clone();
                async move { create(&ctx, n).await.unwrap_or_else(internal) }
            }),
        )
        .route(
            "/trial/{id}",
            get(move |Path(id): Path<i64>| {
                let ctx = c3.clone();
                async move { get_one(&ctx, id).await.unwrap_or_else(internal) }
            })
            .put(move |Path(id): Path<i64>, Json(p): Json<TrialPatch>| {
                let ctx = c4.clone();
                async move { update(&ctx, id, p).await.unwrap_or_else(internal) }
            })
            .delete(move |Path(id): Path<i64>| {
                let ctx = c5.clone();
                async move { remove(&ctx, id).await.unwrap_or_else(internal) }
            }),
        )
        .route(
            "/trial/{id}/end",
            post(move |Path(id): Path<i64>| {
                let ctx = c6.clone();
                async move { end(&ctx, id).await.unwrap_or_else(internal) }
            }),
        )
        .route(
            "/report-line",
            get(move || {
                let ctx = c7.clone();
                async move {
                    let lang = rules(&ctx).await.map(|r| r.alert_lang).unwrap_or_default();
                    let line = Section { ctx: ctx.clone() }
                        .section(ctx.now_ms(), &lang)
                        .await;
                    Json(json!({ "line": line })).into_response()
                }
            }),
        )
}

type Res = anyhow::Result<Response>;

async fn overview(ctx: &Ctx) -> Res {
    let current = refresh(ctx).await?;
    let past = ctx
        .db()
        .fetch_all(
            &format!("{SELECT} WHERE status = 'ended' ORDER BY id DESC"),
            &[],
        )
        .await?;
    let past: Vec<Value> = past
        .iter()
        .map(|r| {
            let p = Period::from_row(r);
            let card: Value = p
                .final_card
                .as_deref()
                .and_then(|c| serde_json::from_str(c).ok())
                .unwrap_or(Value::Null);
            json!({"trial": p.view(), "verdict": card.get("verdict"), "trades": card.get("trades"), "net": card.get("net")})
        })
        .collect();
    Ok(Json(json!({
        "active": current.as_ref().map(|(p, c, t)| json!({"trial": p.view(), "card": c, "trips": t})),
        "past": past,
        "defaults": TrialSettings::default(),
    }))
    .into_response())
}

async fn get_one(ctx: &Ctx, id: i64) -> Res {
    let Some(p) = by_id(ctx, id).await? else {
        return Ok(fail(StatusCode::NOT_FOUND, "no such trial period"));
    };
    if p.status == "active" {
        let (c, t) = card(ctx, &p, ctx.now_ms()).await?;
        return Ok(Json(json!({"trial": p.view(), "card": c, "trips": t})).into_response());
    }
    let card: Value = p
        .final_card
        .as_deref()
        .and_then(|c| serde_json::from_str(c).ok())
        .unwrap_or(Value::Null);
    let trips = all_trips(ctx).await?;
    let rows = past_rows(&p, &card, &trips);
    Ok(Json(json!({"trial": p.view(), "card": card, "trips": rows})).into_response())
}

/// The trade rows of an ended period: rebuilt, with the rules its final card says each trade broke.
pub fn past_rows(p: &Period, card: &Value, trips: &[(i64, Trip)]) -> Vec<TripRow> {
    let broken = |a: i64, k: &str| -> Vec<&'static str> {
        let mut v: Vec<&'static str> = card["violations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|x| x["account"].as_i64() == Some(a) && x["key"].as_str() == Some(k))
            .filter_map(|x| {
                let r = x["rule"].as_str()?;
                sealpilot_core::trial::METRICS
                    .iter()
                    .copied()
                    .find(|m| *m == r)
            })
            .collect();
        v.dedup();
        v
    };
    counted(&p.spec(), trips)
        .into_iter()
        .map(|(a, t)| trip_row(*a, t, broken(*a, &t.key)))
        .collect()
}

async fn create(ctx: &Ctx, n: NewTrial) -> Res {
    let p = logic::problems(n.start_ms, n.end_ms, n.target_trades, &n.settings);
    if !p.is_empty() {
        return Ok(invalid(p));
    }
    refresh(ctx).await?;
    if active(ctx).await?.is_some() {
        return Ok(fail(
            StatusCode::CONFLICT,
            "a trial period is already running; end it first",
        ));
    }
    ctx.db()
        .execute(
            "INSERT INTO trial_periods (account_ids, start_ms, end_ms, target_trades, settings, status, created_at) VALUES (?, ?, ?, ?, ?, 'active', ?)",
            &[
                json!(json!(n.accounts).to_string()),
                json!(n.start_ms),
                json!(n.end_ms),
                json!(n.target_trades),
                json!(json!(n.settings).to_string()),
                json!(ctx.now_ms()),
            ],
        )
        .await?;
    let p = active(ctx).await?;
    Ok(Json(json!({"trial": p.map(|p| p.view())})).into_response())
}

async fn update(ctx: &Ctx, id: i64, patch: TrialPatch) -> Res {
    let Some(p) = by_id(ctx, id).await? else {
        return Ok(fail(StatusCode::NOT_FOUND, "no such trial period"));
    };
    if p.status != "active" {
        return Ok(fail(StatusCode::CONFLICT, "this trial period has ended"));
    }
    let spec = p.spec();
    let start = patch.start_ms.unwrap_or(spec.start_ms);
    let end = patch.end_ms.unwrap_or(spec.end_ms);
    let target = patch.target_trades.unwrap_or(spec.target_trades);
    let settings = patch.settings.unwrap_or(spec.settings);
    let accounts = patch.accounts.unwrap_or(spec.accounts);
    let problems = logic::problems(start, end, target, &settings);
    if !problems.is_empty() {
        return Ok(invalid(problems));
    }
    ctx.db()
        .execute(
            "UPDATE trial_periods SET start_ms = ?, end_ms = ?, target_trades = ?, settings = ?, account_ids = ? WHERE id = ?",
            &[
                json!(start),
                json!(end),
                json!(target),
                json!(json!(settings).to_string()),
                json!(json!(accounts).to_string()),
                json!(id),
            ],
        )
        .await?;
    let p = by_id(ctx, id).await?;
    Ok(Json(json!({"trial": p.map(|p| p.view())})).into_response())
}

async fn end(ctx: &Ctx, id: i64) -> Res {
    let Some(p) = by_id(ctx, id).await? else {
        return Ok(fail(StatusCode::NOT_FOUND, "no such trial period"));
    };
    if p.status != "active" {
        return Ok(fail(StatusCode::CONFLICT, "this trial period has ended"));
    }
    let now = ctx.now_ms();
    // Score as if the period ended now, so it gets a verdict.
    let mut cut = p.clone();
    cut.end_ms = p.end_ms.min(now);
    let (c, _) = card(ctx, &cut, now).await?;
    ctx.db()
        .execute(
            "UPDATE trial_periods SET end_ms = ? WHERE id = ?",
            &[json!(cut.end_ms), json!(id)],
        )
        .await?;
    close(ctx, &p, &c, now).await?;
    let p = by_id(ctx, id).await?;
    Ok(Json(json!({"trial": p.map(|p| p.view()), "card": c})).into_response())
}

async fn remove(ctx: &Ctx, id: i64) -> Res {
    ctx.db()
        .execute(
            "DELETE FROM trial_periods WHERE id = ? AND status = 'ended'",
            &[json!(id)],
        )
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod tests {
    sealpilot_kernel::assert_manifest!("plugin.toml");
}
