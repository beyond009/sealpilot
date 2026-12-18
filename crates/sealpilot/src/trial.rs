//! Trial periods: set up, scored from the trade history on demand, closed when the date or the
//! number of trades is reached (see sealpilot_core::trial).

use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use sealpilot_core::stats::{trip_row, TripRow};
use sealpilot_core::trial::{counted, score, Scorecard, StopCover, TrialSettings, TrialSpec};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct Row {
    id: i64,
    account_ids: String,
    start_ms: i64,
    end_ms: i64,
    target_trades: i64,
    settings: String,
    status: String,
    created_at: i64,
    ended_at: Option<i64>,
    final_card: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrialView {
    id: i64,
    accounts: Vec<i64>,
    start_ms: i64,
    end_ms: i64,
    target_trades: u32,
    settings: TrialSettings,
    status: String,
    created_at: i64,
    ended_at: Option<i64>,
}

impl Row {
    fn spec(&self) -> TrialSpec {
        TrialSpec {
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            target_trades: self.target_trades.max(1) as u32,
            accounts: serde_json::from_str(&self.account_ids).unwrap_or_default(),
            settings: serde_json::from_str(&self.settings).unwrap_or_default(),
        }
    }
    fn view(&self) -> TrialView {
        let s = self.spec();
        TrialView {
            id: self.id,
            accounts: s.accounts,
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            target_trades: s.target_trades,
            settings: s.settings,
            status: self.status.clone(),
            created_at: self.created_at,
            ended_at: self.ended_at,
        }
    }
}

const SELECT: &str = "SELECT id, account_ids, start_ms, end_ms, target_trades, settings, status, created_at, ended_at, final_card FROM trial_periods";

async fn active(s: &AppState) -> Result<Option<Row>, sqlx::Error> {
    sqlx::query_as(&format!("{SELECT} WHERE status = 'active'"))
        .fetch_optional(&s.db)
        .await
}

async fn by_id(s: &AppState, id: i64) -> Result<Row, ApiError> {
    sqlx::query_as(&format!("{SELECT} WHERE id = ?"))
        .bind(id)
        .fetch_optional(&s.db)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such trial period"))
}

/// When each position was first fully covered by stops (step 2 records these; empty until then).
async fn stop_cover(s: &AppState) -> Option<StopCover> {
    let rows: Vec<(i64, i64, Option<i64>)> =
        sqlx::query_as("SELECT account_id, opened_ms, first_full_ms FROM trip_stop_cover")
            .fetch_all(&s.db)
            .await
            .ok()?;
    Some(rows.into_iter().map(|(a, o, f)| ((a, o), f)).collect())
}

/// The scorecard of a period now, and the counted trades as trade rows (for the trade chart).
pub async fn card(
    s: &AppState,
    row: &Row,
    now: i64,
) -> Result<(Scorecard, Vec<TripRow>), ApiError> {
    let rules = crate::api::load_rules(s).await?;
    let trips = crate::sync::load_all_trips(s)
        .await
        .map_err(|_| ApiError::internal())?;
    let spec = row.spec();
    let cover = stop_cover(s).await;
    let c = score(&spec, &trips, cover.as_ref(), now, rules.tz_offset_min);
    let rows = counted(&spec, &trips)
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
    Ok((c, rows))
}

/// Close the period, keeping its final scorecard.
async fn close(s: &AppState, row: &Row, c: &Scorecard, now: i64) -> Result<(), ApiError> {
    sqlx::query("UPDATE trial_periods SET status = 'ended', ended_at = ?, final_card = ? WHERE id = ? AND status = 'active'")
        .bind(now)
        .bind(serde_json::to_string(c).map_err(|_| ApiError::internal())?)
        .bind(row.id)
        .execute(&s.db)
        .await?;
    Ok(())
}

/// Close the running period if its date or trade count is reached. Returns it scored.
pub async fn refresh(s: &AppState) -> Result<Option<(Row, Scorecard, Vec<TripRow>)>, ApiError> {
    let Some(row) = active(s).await? else {
        return Ok(None);
    };
    let now = now_ms();
    let (c, rows) = card(s, &row, now).await?;
    if c.finished {
        close(s, &row, &c, now).await?;
        return Ok(None);
    }
    Ok(Some((row, c, rows)))
}

pub async fn get(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let current = refresh(&s).await?;
    let past: Vec<Row> =
        sqlx::query_as(&format!("{SELECT} WHERE status = 'ended' ORDER BY id DESC"))
            .fetch_all(&s.db)
            .await?;
    let past: Vec<Value> = past
        .iter()
        .map(|r| {
            let card: Value = r
                .final_card
                .as_deref()
                .and_then(|c| serde_json::from_str(c).ok())
                .unwrap_or(Value::Null);
            json!({"trial": r.view(), "verdict": card.get("verdict"), "trades": card.get("trades"), "net": card.get("net")})
        })
        .collect();
    Ok(Json(json!({
        "active": current.as_ref().map(|(r, c, t)| json!({"trial": r.view(), "card": c, "trips": t})),
        "past": past,
        "defaults": TrialSettings::default(),
    })))
}

pub async fn get_one(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let row = by_id(&s, id).await?;
    if row.status == "active" {
        let (c, t) = card(&s, &row, now_ms()).await?;
        return Ok(Json(json!({"trial": row.view(), "card": c, "trips": t})));
    }
    let card: Value = row
        .final_card
        .as_deref()
        .and_then(|c| serde_json::from_str(c).ok())
        .unwrap_or(Value::Null);
    // The trade rows are rebuilt (the final card keeps which trades broke which rule).
    let t = card_rows(&s, &row, &card).await?;
    Ok(Json(json!({"trial": row.view(), "card": card, "trips": t})))
}

async fn card_rows(s: &AppState, row: &Row, card: &Value) -> Result<Vec<TripRow>, ApiError> {
    let trips = crate::sync::load_all_trips(s)
        .await
        .map_err(|_| ApiError::internal())?;
    let spec = row.spec();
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
    let rows = counted(&spec, &trips)
        .into_iter()
        .map(|(a, t)| trip_row(*a, t, broken(*a, &t.key)))
        .collect();
    Ok(rows)
}

#[derive(Debug, Deserialize)]
pub struct NewTrial {
    start_ms: i64,
    end_ms: i64,
    target_trades: u32,
    #[serde(default)]
    accounts: Vec<i64>,
    #[serde(default)]
    settings: TrialSettings,
}

fn check(start: i64, end: i64, target: u32, settings: &TrialSettings) -> Result<(), ApiError> {
    let mut p: Vec<&str> = settings.problems();
    if end <= start {
        p.push("end_ms");
    }
    if target == 0 || target > 100_000 {
        p.push("target_trades");
    }
    if p.is_empty() {
        Ok(())
    } else {
        Err(ApiError::with_details(
            StatusCode::BAD_REQUEST,
            "invalid trial period",
            json!(p),
        ))
    }
}

pub async fn create(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(n): Json<NewTrial>,
) -> Result<Json<Value>, ApiError> {
    check(n.start_ms, n.end_ms, n.target_trades, &n.settings)?;
    refresh(&s).await?;
    if active(&s).await?.is_some() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "a trial period is already running; end it first",
        ));
    }
    let id = sqlx::query("INSERT INTO trial_periods (account_ids, start_ms, end_ms, target_trades, settings, status, created_at) VALUES (?, ?, ?, ?, ?, 'active', ?)")
        .bind(json!(n.accounts).to_string())
        .bind(n.start_ms)
        .bind(n.end_ms)
        .bind(n.target_trades as i64)
        .bind(json!(n.settings).to_string())
        .bind(now_ms())
        .execute(&s.db)
        .await?
        .last_insert_rowid();
    Ok(Json(json!({"trial": by_id(&s, id).await?.view()})))
}

#[derive(Debug, Deserialize)]
pub struct TrialPatch {
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    target_trades: Option<u32>,
    accounts: Option<Vec<i64>>,
    settings: Option<TrialSettings>,
}

/// Change the running period: thresholds, end, target or accounts. The scorecard follows at once.
pub async fn update(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(p): Json<TrialPatch>,
) -> Result<Json<Value>, ApiError> {
    let row = by_id(&s, id).await?;
    if row.status != "active" {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "this trial period has ended",
        ));
    }
    let spec = row.spec();
    let start = p.start_ms.unwrap_or(spec.start_ms);
    let end = p.end_ms.unwrap_or(spec.end_ms);
    let target = p.target_trades.unwrap_or(spec.target_trades);
    let settings = p.settings.unwrap_or(spec.settings);
    let accounts = p.accounts.unwrap_or(spec.accounts);
    check(start, end, target, &settings)?;
    sqlx::query("UPDATE trial_periods SET start_ms = ?, end_ms = ?, target_trades = ?, settings = ?, account_ids = ? WHERE id = ?")
        .bind(start)
        .bind(end)
        .bind(target as i64)
        .bind(json!(settings).to_string())
        .bind(json!(accounts).to_string())
        .bind(id)
        .execute(&s.db)
        .await?;
    Ok(Json(json!({"trial": by_id(&s, id).await?.view()})))
}

/// End the running period now, keeping its scorecard as it stands.
pub async fn end(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let row = by_id(&s, id).await?;
    if row.status != "active" {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "this trial period has ended",
        ));
    }
    let now = now_ms();
    // Score as if the period ended now, so it gets a verdict.
    let mut cut = row.clone();
    cut.end_ms = row.end_ms.min(now);
    let (c, _) = card(&s, &cut, now).await?;
    sqlx::query("UPDATE trial_periods SET end_ms = ? WHERE id = ?")
        .bind(cut.end_ms)
        .bind(id)
        .execute(&s.db)
        .await?;
    close(&s, &row, &c, now).await?;
    Ok(Json(
        json!({"trial": by_id(&s, id).await?.view(), "card": c}),
    ))
}

pub async fn remove(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    sqlx::query("DELETE FROM trial_periods WHERE id = ? AND status = 'ended'")
        .bind(id)
        .execute(&s.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
