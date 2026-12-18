//! Rules the user writes in JavaScript (docs/custom-rules.md): stored here, run on every check of the
//! monitor, and replayed over the trade history before they are turned on.

pub mod engine;

use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use engine::{Engine, RuleAlert};
use sealpilot_core::live::{day_start, Alert, LiveState, Message, Snapshot};
use sealpilot_core::trips::{Dir, Trip};
use sealpilot_core::RuleSettings;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

pub const SPEC: &str = include_str!("../../../../docs/custom-rules.md");
/// Failed runs in a row before a rule is turned off.
const MAX_FAILURES: i64 = 10;
/// Closed trades a live run sees (the most recent).
const LIVE_TRADES: i64 = 3000;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

/// The last snapshot the monitor took, for "test on the current account".
static LAST: Mutex<Option<Snapshot>> = Mutex::new(None);
/// One replay at a time: each can use a core for some seconds.
static REPLAY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn side(d: Dir) -> &'static str {
    match d {
        Dir::Long => "long",
        Dir::Short => "short",
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CtxAccount {
    id: i64,
    label: String,
    exchange: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CtxPosition {
    account: i64,
    account_label: String,
    symbol: String,
    base: String,
    side: &'static str,
    qty: f64,
    entry: f64,
    mark: Option<f64>,
    upl: Option<f64>,
    notional: f64,
    leverage: Option<f64>,
    liq_price: Option<f64>,
    opened_at: i64,
    max_qty: f64,
    max_notional: f64,
    stop_covered: Option<f64>,
    stop_loss: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CtxStop {
    account: i64,
    symbol: String,
    side: &'static str,
    trigger: f64,
    share: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CtxOrder {
    account: i64,
    symbol: String,
    side: String,
    position_side: Option<&'static str>,
    price: f64,
    qty: f64,
    #[serde(rename = "type")]
    kind: String,
    reduce_only: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CtxTrade {
    account: i64,
    account_label: String,
    symbol: String,
    base: String,
    side: &'static str,
    opened_at: i64,
    closed_at: i64,
    entry: f64,
    exit: f64,
    max_qty: f64,
    notional: f64,
    gross: f64,
    fees: f64,
    funding: f64,
    net: f64,
    liquidated: bool,
    leverage: Option<f64>,
    adds: Option<u32>,
    adds_to_loser: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Ctx<'a> {
    now: i64,
    replay: bool,
    day_start: i64,
    tz_offset_min: i32,
    lang: &'a str,
    accounts: &'a [CtxAccount],
    positions: Vec<CtxPosition>,
    stops: Vec<CtxStop>,
    orders: Vec<CtxOrder>,
    day_pnl: f64,
    day_pnl_by_account: BTreeMap<String, f64>,
    settings: &'a RuleSettings,
}

fn label_of(accounts: &[CtxAccount], id: i64) -> String {
    accounts
        .iter()
        .find(|a| a.id == id)
        .map(|a| a.label.clone())
        .unwrap_or_default()
}

fn ctx_trade(accounts: &[CtxAccount], id: i64, t: &Trip) -> CtxTrade {
    CtxTrade {
        account: id,
        account_label: label_of(accounts, id),
        symbol: t.inst.clone(),
        base: t.base.clone(),
        side: side(t.dir),
        opened_at: t.opened_ms,
        closed_at: t.closed_ms,
        entry: t.entry_px,
        exit: t.exit_px,
        max_qty: t.max_qty,
        notional: t.notional,
        gross: t.gross,
        fees: t.fee,
        funding: t.funding,
        net: t.net,
        liquidated: t.liquidated,
        leverage: t.leverage,
        adds: t.facts.as_ref().map(|f| f.adds),
        adds_to_loser: t.facts.as_ref().map(|f| f.adds_loser),
    }
}

/// The live part of the context, from the monitor's state and last snapshot.
fn live_parts(
    snap: &Snapshot,
    ls: &LiveState,
    accounts: &[CtxAccount],
) -> (Vec<CtxPosition>, Vec<CtxStop>, Vec<CtxOrder>) {
    let positions = ls
        .trips
        .values()
        .filter(|t| t.closed_ms.is_none())
        .map(|t| {
            let p = snap
                .positions
                .iter()
                .find(|p| p.account == t.account && p.inst == t.inst && p.dir == t.dir);
            CtxPosition {
                account: t.account,
                account_label: label_of(accounts, t.account),
                symbol: t.inst.clone(),
                base: t.base.clone(),
                side: side(t.dir),
                qty: t.qty,
                entry: t.entry,
                mark: Some(t.mark),
                upl: Some(t.upl),
                notional: t.notional,
                leverage: p.and_then(|p| p.leverage),
                liq_price: p.and_then(|p| p.liq_px),
                opened_at: t.opened_ms,
                max_qty: t.max_qty,
                max_notional: t.max_notional,
                stop_covered: Some(t.stop_frac),
                stop_loss: Some(t.stop_loss),
            }
        })
        .collect();
    let stops = snap
        .stops
        .iter()
        .map(|s| CtxStop {
            account: s.account,
            symbol: s.inst.clone(),
            side: side(s.dir),
            trigger: s.trigger,
            share: s.frac,
        })
        .collect();
    let orders = snap
        .orders
        .iter()
        .map(|o| CtxOrder {
            account: o.account,
            symbol: o.inst.clone(),
            side: o.side.clone(),
            position_side: o.dir.map(side),
            price: o.px,
            qty: o.qty,
            kind: o.kind.clone(),
            reduce_only: o.reduce_only,
        })
        .collect();
    (positions, stops, orders)
}

async fn ctx_accounts(s: &AppState) -> Result<Vec<CtxAccount>, sqlx::Error> {
    let rows: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT id, label, account_kind FROM accounts ORDER BY id")
            .fetch_all(&s.db)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(id, label, exchange)| CtxAccount {
            id,
            label,
            exchange,
        })
        .collect())
}

/// Closed trades oldest first, the most recent `limit` of them.
async fn load_trades(s: &AppState, limit: i64) -> Result<Vec<(i64, Trip)>, sqlx::Error> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT account_id, data FROM (SELECT account_id, data, closed_ms FROM trips ORDER BY closed_ms DESC LIMIT ?) ORDER BY closed_ms",
    )
    .bind(limit)
    .fetch_all(&s.db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(a, d)| serde_json::from_str(&d).ok().map(|t| (a, t)))
        .collect())
}

fn day_pnl_of(trades: &[CtxTrade], since: i64, until: i64) -> (f64, BTreeMap<String, f64>) {
    let mut by = BTreeMap::new();
    let mut total = 0.0;
    for t in trades
        .iter()
        .filter(|t| t.closed_at >= since && t.closed_at <= until)
    {
        total += t.net;
        *by.entry(t.account.to_string()).or_insert(0.0) += t.net;
    }
    (total, by)
}

/// Whether an alert with this key goes out now, by the same rule as the built-in ones: once per key,
/// or again after `remind_min`. Records the send.
fn due(sent: &mut BTreeMap<String, i64>, key: &str, a: &RuleAlert, now: i64) -> bool {
    if let Some(last) = sent.get(key) {
        match a.remind_min {
            Some(m) if (now - last) as f64 >= m * 60_000.0 => {}
            _ => return false,
        }
    }
    sent.insert(key.to_string(), now);
    true
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct RuleRow {
    id: i64,
    name: String,
    source: String,
    state: String,
    failures: i64,
}

struct LiveResult {
    id: i64,
    out: Result<engine::RunOut, String>,
}

/// Run the enabled rules on this check. Called by the monitor after the built-in rules; returns the
/// alerts to send and records their keys in `ls.sent`.
pub async fn run_live(
    s: &Arc<AppState>,
    snap: &Snapshot,
    ls: &mut LiveState,
    rules: &RuleSettings,
) -> Vec<Alert> {
    *LAST.lock().expect("last snapshot") = Some(snap.clone());
    let rows: Vec<RuleRow> = match sqlx::query_as(
        "SELECT id, name, source, state, failures FROM custom_rules WHERE enabled = 1 ORDER BY id",
    )
    .fetch_all(&s.db)
    .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("custom rules: {e}");
            return Vec::new();
        }
    };
    if rows.is_empty() {
        return Vec::new();
    }
    let (accounts, trips) = match (ctx_accounts(s).await, load_trades(s, LIVE_TRADES).await) {
        (Ok(a), Ok(t)) => (a, t),
        (Err(e), _) | (_, Err(e)) => {
            tracing::warn!("custom rules: {e}");
            return Vec::new();
        }
    };
    let now = snap.ts;
    let trades: Vec<CtxTrade> = trips
        .iter()
        .map(|(a, t)| ctx_trade(&accounts, *a, t))
        .collect();
    let day = day_start(now, rules.tz_offset_min);
    let (positions, stops, orders) = live_parts(snap, ls, &accounts);
    let ctx = Ctx {
        now,
        replay: false,
        day_start: day,
        tz_offset_min: rules.tz_offset_min,
        lang: &rules.alert_lang,
        accounts: &accounts,
        positions,
        stops,
        orders,
        day_pnl: snap.day_pnl.values().sum(),
        day_pnl_by_account: snap
            .day_pnl
            .iter()
            .map(|(k, v)| (k.to_string(), *v))
            .collect(),
        settings: rules,
    };
    let ctx_json = serde_json::to_string(&ctx).unwrap_or_default();
    let trades_json = serde_json::to_string(&trades).unwrap_or_default();
    let n = trades.len();
    let jobs: Vec<(i64, String, Value)> = rows
        .iter()
        .map(|r| {
            (
                r.id,
                r.source.clone(),
                serde_json::from_str(&r.state).unwrap_or(json!({})),
            )
        })
        .collect();
    let results = tokio::task::spawn_blocking(move || {
        jobs.into_iter()
            .map(|(id, source, state)| LiveResult {
                id,
                out: Engine::load(&source).and_then(|e| {
                    e.set_trades(&trades_json)?;
                    e.run(&ctx_json, &state, n)
                }),
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    let mut alerts = Vec::new();
    for r in results {
        let Some(row) = rows.iter().find(|x| x.id == r.id) else {
            continue;
        };
        match r.out {
            Ok(out) => {
                let _ = sqlx::query(
                    "UPDATE custom_rules SET state = ?, failures = 0, last_error = NULL, last_run_at = ? WHERE id = ?",
                )
                .bind(out.state.to_string())
                .bind(now)
                .bind(row.id)
                .execute(&s.db)
                .await;
                for a in out.alerts {
                    let key = format!("custom:{}:{}", row.id, a.key);
                    if due(&mut ls.sent, &key, &a, now) {
                        alerts.push(Alert {
                            rule: "custom".into(),
                            key,
                            ts: now,
                            message: Message::Custom {
                                rule: row.name.clone(),
                                text: a.text,
                            },
                        });
                    }
                }
            }
            Err(e) => {
                let failures = row.failures + 1;
                let off = failures >= MAX_FAILURES;
                tracing::warn!("custom rule {} failed: {e}", row.id);
                let _ = sqlx::query(
                    "UPDATE custom_rules SET failures = ?, last_error = ?, last_run_at = ?, enabled = CASE WHEN ? THEN 0 ELSE enabled END WHERE id = ?",
                )
                .bind(failures)
                .bind(&e)
                .bind(now)
                .bind(off)
                .bind(row.id)
                .execute(&s.db)
                .await;
                if off {
                    let zh = rules.alert_lang == "zh";
                    alerts.push(Alert {
                        rule: "custom".into(),
                        key: format!("custom:{}:off:{now}", row.id),
                        ts: now,
                        message: Message::Custom {
                            rule: row.name.clone(),
                            text: if zh {
                                format!("连续 {MAX_FAILURES} 次运行出错，已停用。最后的错误：{e}")
                            } else {
                                format!("turned off after {MAX_FAILURES} failed runs in a row. Last error: {e}")
                            },
                        },
                    });
                }
            }
        }
    }
    alerts
}

// ---------- replay ----------

#[derive(Debug, Clone, Serialize)]
pub struct ReplayAlert {
    ts: i64,
    text: String,
    key: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct TestResult {
    name: String,
    description: String,
    /// The rule on the accounts as they are now (nothing is sent).
    now: Vec<ReplayAlert>,
    now_logs: Vec<String>,
    now_error: Option<String>,
    /// The rule over past trades.
    days: i64,
    runs: usize,
    trades: usize,
    total_alerts: usize,
    alerts: Vec<ReplayAlert>,
    logs: Vec<String>,
    error: Option<ReplayError>,
    stopped_early: bool,
    ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReplayError {
    ts: i64,
    message: String,
}

const REPLAY_RUNS: usize = 8000;
const REPLAY_MS: u128 = 30_000;
const REPLAY_SHOWN: usize = 500;

/// Times to run the rule at: each open and close, and every hour while something is open.
fn replay_points(trades: &[CtxTrade], from: i64, to: i64) -> Vec<i64> {
    let mut pts = Vec::new();
    for t in trades {
        if t.opened_at >= from && t.opened_at <= to {
            pts.push(t.opened_at);
        }
        if t.closed_at >= from && t.closed_at <= to {
            pts.push(t.closed_at);
        }
        let mut h = (t.opened_at.max(from) / HOUR + 1) * HOUR;
        while h < t.closed_at.min(to) {
            pts.push(h);
            h += HOUR;
        }
    }
    pts.sort_unstable();
    pts.dedup();
    if pts.len() > REPLAY_RUNS {
        pts.drain(..pts.len() - REPLAY_RUNS);
    }
    pts
}

/// Positions open at `t` (opened at or before, closed after), as far as the history knows them.
fn replay_positions(trades: &[CtxTrade], t: i64) -> Vec<CtxPosition> {
    trades
        .iter()
        .filter(|x| x.opened_at <= t && x.closed_at > t)
        .map(|x| CtxPosition {
            account: x.account,
            account_label: x.account_label.clone(),
            symbol: x.symbol.clone(),
            base: x.base.clone(),
            side: x.side,
            qty: x.max_qty,
            entry: x.entry,
            mark: None,
            upl: None,
            notional: x.notional,
            leverage: x.leverage,
            liq_price: None,
            opened_at: x.opened_at,
            max_qty: x.max_qty,
            max_notional: x.notional,
            stop_covered: None,
            stop_loss: None,
        })
        .collect()
}

/// Positions, stops, orders and realized result per account, as the monitor last saw them.
type LiveParts = (
    Vec<CtxPosition>,
    Vec<CtxStop>,
    Vec<CtxOrder>,
    BTreeMap<i64, f64>,
);

#[allow(clippy::too_many_arguments)]
fn test_blocking(
    source: &str,
    days: i64,
    now: i64,
    rules: &RuleSettings,
    accounts: &[CtxAccount],
    trades: &[CtxTrade],
    live: Option<LiveParts>,
) -> Result<TestResult, String> {
    let started = std::time::Instant::now();
    let e = Engine::load(source)?;
    let mut r = TestResult {
        name: e.meta.name.clone(),
        description: e.meta.description.clone(),
        days,
        ..Default::default()
    };
    e.set_trades(&serde_json::to_string(trades).map_err(|e| e.to_string())?)?;
    let closed_by = |t: i64| trades.partition_point(|x| x.closed_at <= t);
    // Now, on the live accounts (or with no positions if the monitor has not run yet).
    let (positions, stops, orders, day_pnl) = live.unwrap_or_default();
    let ctx = Ctx {
        now,
        replay: false,
        day_start: day_start(now, rules.tz_offset_min),
        tz_offset_min: rules.tz_offset_min,
        lang: &rules.alert_lang,
        accounts,
        positions,
        stops,
        orders,
        day_pnl: day_pnl.values().sum(),
        day_pnl_by_account: day_pnl.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        settings: rules,
    };
    match e.run(
        &serde_json::to_string(&ctx).unwrap_or_default(),
        &json!({}),
        closed_by(now),
    ) {
        Ok(out) => {
            r.now = out
                .alerts
                .into_iter()
                .map(|a| ReplayAlert {
                    ts: now,
                    text: a.text,
                    key: a.key,
                })
                .collect();
            r.now_logs = out.logs;
        }
        Err(err) => r.now_error = Some(err),
    }
    // The history.
    let from = now - days * DAY;
    r.trades = trades.iter().filter(|t| t.closed_at >= from).count();
    let mut state = json!({});
    let mut sent = BTreeMap::new();
    for t in replay_points(trades, from, now) {
        if started.elapsed().as_millis() > REPLAY_MS {
            r.stopped_early = true;
            break;
        }
        let day = day_start(t, rules.tz_offset_min);
        let n = closed_by(t);
        let (day_pnl, by) = day_pnl_of(&trades[..n], day, t);
        let ctx = Ctx {
            now: t,
            replay: true,
            day_start: day,
            tz_offset_min: rules.tz_offset_min,
            lang: &rules.alert_lang,
            accounts,
            positions: replay_positions(trades, t),
            stops: Vec::new(),
            orders: Vec::new(),
            day_pnl,
            day_pnl_by_account: by,
            settings: rules,
        };
        r.runs += 1;
        match e.run(&serde_json::to_string(&ctx).unwrap_or_default(), &state, n) {
            Ok(out) => {
                state = out.state;
                for l in out.logs {
                    if r.logs.len() < 50 {
                        r.logs.push(l);
                    }
                }
                for a in out.alerts {
                    if due(&mut sent, &a.key, &a, t) {
                        r.total_alerts += 1;
                        if r.alerts.len() < REPLAY_SHOWN {
                            r.alerts.push(ReplayAlert {
                                ts: t,
                                text: a.text,
                                key: a.key,
                            });
                        }
                    }
                }
            }
            Err(message) => {
                r.error = Some(ReplayError { ts: t, message });
                break;
            }
        }
    }
    r.ms = started.elapsed().as_millis() as u64;
    Ok(r)
}

// ---------- API ----------

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct RuleView {
    id: i64,
    name: String,
    source: String,
    enabled: bool,
    last_error: Option<String>,
    last_run_at: Option<i64>,
    failures: i64,
    created_at: i64,
    updated_at: i64,
}

const SELECT: &str = "SELECT id, name, source, enabled, last_error, last_run_at, failures, created_at, updated_at FROM custom_rules";

fn bad(m: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, m)
}

/// Load the file to check it and read its name.
async fn meta_of(source: String) -> Result<engine::Meta, ApiError> {
    let m = tokio::task::spawn_blocking(move || Engine::load(&source).map(|e| e.meta))
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(bad)?;
    if m.name.is_empty() {
        return Err(bad(
            "give the rule a name: export default { name: \"…\", check(ctx) { … } }",
        ));
    }
    Ok(m)
}

pub async fn list(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Result<Json<Vec<RuleView>>, ApiError> {
    Ok(Json(
        sqlx::query_as(&format!("{SELECT} ORDER BY id"))
            .fetch_all(&s.db)
            .await?,
    ))
}

async fn one(s: &AppState, id: i64) -> Result<RuleView, ApiError> {
    sqlx::query_as(&format!("{SELECT} WHERE id = ?"))
        .bind(id)
        .fetch_optional(&s.db)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such rule"))
}

#[derive(Debug, Deserialize)]
pub struct NewRule {
    source: String,
    #[serde(default)]
    enabled: bool,
}

pub async fn create(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(n): Json<NewRule>,
) -> Result<Json<RuleView>, ApiError> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM custom_rules")
        .fetch_one(&s.db)
        .await?;
    if count >= 50 {
        return Err(bad("at most 50 rules"));
    }
    let m = meta_of(n.source.clone()).await?;
    let now = now_ms();
    let id = sqlx::query(
        "INSERT INTO custom_rules (name, source, enabled, created_at, updated_at) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(engine::cut(&m.name, 80))
    .bind(&n.source)
    .bind(n.enabled)
    .bind(now)
    .bind(now)
    .execute(&s.db)
    .await?
    .last_insert_rowid();
    crate::monitor::kick(&s);
    Ok(Json(one(&s, id).await?))
}

#[derive(Debug, Deserialize)]
pub struct RulePatch {
    source: Option<String>,
    enabled: Option<bool>,
    /// Forget what the rule remembered (ctx.state).
    #[serde(default)]
    reset_state: bool,
}

pub async fn update(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(p): Json<RulePatch>,
) -> Result<Json<RuleView>, ApiError> {
    one(&s, id).await?;
    let now = now_ms();
    if let Some(src) = p.source {
        let m = meta_of(src.clone()).await?;
        sqlx::query("UPDATE custom_rules SET name = ?, source = ?, failures = 0, last_error = NULL, updated_at = ? WHERE id = ?")
            .bind(engine::cut(&m.name, 80))
            .bind(&src)
            .bind(now)
            .bind(id)
            .execute(&s.db)
            .await?;
    }
    if let Some(on) = p.enabled {
        sqlx::query("UPDATE custom_rules SET enabled = ?, failures = CASE WHEN ? THEN 0 ELSE failures END, updated_at = ? WHERE id = ?")
            .bind(on)
            .bind(on)
            .bind(now)
            .bind(id)
            .execute(&s.db)
            .await?;
    }
    if p.reset_state {
        sqlx::query("UPDATE custom_rules SET state = '{}' WHERE id = ?")
            .bind(id)
            .execute(&s.db)
            .await?;
    }
    crate::monitor::kick(&s);
    Ok(Json(one(&s, id).await?))
}

pub async fn remove(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    sqlx::query("DELETE FROM custom_rules WHERE id = ?")
        .bind(id)
        .execute(&s.db)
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

pub async fn test(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(q): Json<TestRequest>,
) -> Result<Json<TestResult>, ApiError> {
    let _one = REPLAY.try_lock().map_err(|_| {
        ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "another test is running; try again in a moment",
        )
    })?;
    let rules = crate::api::load_rules(&s).await?;
    let accounts = ctx_accounts(&s).await?;
    let trades: Vec<CtxTrade> = load_trades(&s, 20_000)
        .await?
        .iter()
        .map(|(a, t)| ctx_trade(&accounts, *a, t))
        .collect();
    let snap = LAST.lock().expect("last snapshot").clone();
    let live = match snap {
        Some(snap) => {
            let ls: LiveState = sqlx::query_scalar::<_, String>(
                "SELECT value FROM settings WHERE key = 'live_state'",
            )
            .fetch_optional(&s.db)
            .await?
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default();
            let (p, st, o) = live_parts(&snap, &ls, &accounts);
            Some((p, st, o, snap.day_pnl.clone()))
        }
        None => None,
    };
    let days = q.days.clamp(1, 3650);
    let now = now_ms();
    let r = tokio::task::spawn_blocking(move || {
        test_blocking(&q.source, days, now, &rules, &accounts, &trades, live)
    })
    .await
    .map_err(|_| ApiError::internal())?
    .map_err(bad)?;
    Ok(Json(r))
}

pub async fn spec(_: Authed) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
        SPEC,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trade(a: i64, open: i64, close: i64, net: f64) -> CtxTrade {
        CtxTrade {
            account: a,
            account_label: "A".into(),
            symbol: "BTCUSDT".into(),
            base: "BTC".into(),
            side: "long",
            opened_at: open,
            closed_at: close,
            entry: 100.0,
            exit: 101.0,
            max_qty: 1.0,
            notional: 100.0,
            gross: net,
            fees: 0.0,
            funding: 0.0,
            net,
            liquidated: false,
            leverage: None,
            adds: None,
            adds_to_loser: None,
        }
    }

    #[test]
    fn replay_points_cover_opens_closes_and_hours() {
        let t = [trade(1, 30 * 60_000, 3 * HOUR + 5, 1.0)];
        assert_eq!(
            replay_points(&t, 0, 10 * HOUR),
            vec![30 * 60_000, HOUR, 2 * HOUR, 3 * HOUR, 3 * HOUR + 5]
        );
        assert_eq!(replay_positions(&t, HOUR).len(), 1);
        assert!(replay_positions(&t, 3 * HOUR + 5).is_empty());
    }

    #[test]
    fn replay_runs_the_rule_over_history() {
        let accounts = vec![CtxAccount {
            id: 1,
            label: "A".into(),
            exchange: "okx".into(),
        }];
        let trades = vec![
            trade(1, 0, HOUR, -10.0),
            trade(1, 2 * HOUR, 3 * HOUR, -20.0),
            trade(1, 4 * HOUR, 5 * HOUR, 5.0),
            trade(1, 5 * HOUR + 1, 6 * HOUR, 1.0),
        ];
        let src = r#"export default { name: "Two losses", check(ctx) {
            const last = ctx.trades.slice(-2);
            if (last.length === 2 && last.every(t => t.net < 0))
              for (const p of ctx.positions) ctx.alert(`after two losses: ${p.symbol}`, { key: String(p.openedAt) });
        } }"#;
        let rules = RuleSettings::default();
        let r = test_blocking(src, 1, 7 * HOUR, &rules, &accounts, &trades, None).unwrap();
        assert_eq!(r.name, "Two losses");
        assert!(r.error.is_none(), "{:?}", r.error);
        // Only the third trade opens right after two losses; it alerts once, not every hour.
        assert_eq!(r.total_alerts, 1);
        assert_eq!(r.alerts[0].ts, 4 * HOUR);
        assert!(r.now.is_empty());
    }

    #[test]
    fn replay_reports_the_first_error() {
        let accounts = vec![];
        let trades = vec![trade(1, 0, HOUR, -10.0)];
        let src = "export default { name: 'x', check(ctx) { if (ctx.replay) ctx.positions[0].mark.toFixed(2) } }";
        let r = test_blocking(
            src,
            1,
            2 * HOUR,
            &RuleSettings::default(),
            &accounts,
            &trades,
            None,
        )
        .unwrap();
        let e = r.error.unwrap();
        assert_eq!(e.ts, 0);
        assert!(e.message.contains("null"), "{}", e.message);
    }

    #[test]
    fn reminders_follow_remind_minutes() {
        let a = RuleAlert {
            text: "t".into(),
            key: "k".into(),
            remind_min: Some(60.0),
        };
        let mut sent = BTreeMap::new();
        assert!(due(&mut sent, "k", &a, 0));
        assert!(!due(&mut sent, "k", &a, 30 * 60_000));
        assert!(due(&mut sent, "k", &a, HOUR));
        let once = RuleAlert {
            remind_min: None,
            ..a
        };
        assert!(!due(&mut sent, "k", &once, 100 * HOUR));
    }
}
