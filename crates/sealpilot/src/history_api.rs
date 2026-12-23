//! Sync controls, history downloads and file imports, dashboard and trade list.

use crate::api::load_rules;
use crate::auth::Authed;
use crate::{sync, ApiError, AppState};
use axum::extract::{Multipart, Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use sealpilot_core::history::tag_rules;
use sealpilot_core::stats::{dashboard as build_dashboard, trip_row, Dashboard, TripRow};
use sealpilot_core::Trip;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

/// The history sync (`sync.history`), or 503 while it is off.
fn history_sync(
    s: &AppState,
) -> Result<Arc<dyn sealpilot_kernel::exchange::HistorySync>, ApiError> {
    s.kernel
        .service::<dyn sealpilot_kernel::exchange::HistorySync>()
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "the history sync plugin (sync.history) is off; turn it on under Plugins",
            )
        })
}

async fn account_exists(s: &AppState, id: i64) -> Result<String, ApiError> {
    let kind: Option<String> = sqlx::query_scalar("SELECT account_kind FROM accounts WHERE id = ?")
        .bind(id)
        .fetch_optional(&s.db)
        .await?;
    kind.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such account"))
}

pub async fn sync_now(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    if account_exists(&s, id).await? == sealpilot_kernel::MANUAL_KIND {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "this account holds imported history; it has no exchange to sync",
        ));
    }
    let started = history_sync(&s)?.spawn_sync(id);
    Ok(Json(json!({"started": started})))
}

pub async fn start_history_download(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let kind = account_exists(&s, id).await?;
    if !matches!(kind.as_str(), "binance_pm" | "binance_um") {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "history downloads are for Binance futures accounts",
        ));
    }
    let started = history_sync(&s)?
        .spawn_full_history(id)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!({"started": started})))
}

pub async fn history_jobs(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let jobs = history_sync(&s)?
        .jobs(id)
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    Ok(Json(json!(jobs
        .into_iter()
        .map(|j| json!({
            "kind": j.kind, "start_ms": j.start_ms, "end_ms": j.end_ms, "status": j.status, "rows": j.rows,
            "message": j.message, "requested_at": j.requested_at,
        }))
        .collect::<Vec<_>>())))
}

pub async fn import_files(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
    mut mp: Multipart,
) -> Result<Json<Value>, ApiError> {
    account_exists(&s, id).await?;
    let mut all = sealpilot_exchange::files::Parsed::default();
    while let Some(field) = mp
        .next_field()
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?
    {
        let name = field.file_name().unwrap_or("upload").to_string();
        let bytes = field
            .bytes()
            .await
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
        let p = sealpilot_exchange::files::parse_binance_file(&name, &bytes)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("{name}: {e}")))?;
        all.fills.extend(p.fills);
        all.income.extend(p.income);
        all.skipped_files.extend(p.skipped_files);
    }
    let batch = sealpilot_kernel::exchange::HistoryBatch {
        fills: all
            .fills
            .iter()
            .map(|f| serde_json::from_value(json!(f)))
            .collect::<Result<_, _>>()
            .map_err(|_| ApiError::internal())?,
        income: all
            .income
            .iter()
            .map(|(i, tx)| {
                serde_json::from_value(json!({
                    "ts": i.ts, "kind": i.kind, "inst": i.inst, "amount": i.amount, "tx_id": tx,
                }))
            })
            .collect::<Result<_, _>>()
            .map_err(|_| ApiError::internal())?,
        source: "fills".into(),
        ..Default::default()
    };
    let (fills, income) = history_sync(&s)?
        .import(id, batch)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(
        json!({"new_fills": fills, "new_income": income, "skipped_files": all.skipped_files}),
    ))
}

#[derive(Deserialize)]
pub struct ViewQuery {
    /// Minutes east of UTC (browser's offset, e.g. 480 for UTC+8).
    #[serde(default)]
    tz: i32,
    /// Only this account.
    account: Option<i64>,
    /// Closed at or after / before (ms).
    from: Option<i64>,
    to: Option<i64>,
}

async fn selected(s: &AppState, q: &ViewQuery) -> Result<Vec<(i64, Trip)>, ApiError> {
    let all = sync::load_all_trips(s).await.map_err(|e| {
        tracing::error!("load trips: {e:#}");
        ApiError::internal()
    })?;
    Ok(all
        .into_iter()
        .filter(|(a, t)| {
            q.account.is_none_or(|x| x == *a)
                && q.from.is_none_or(|f| t.closed_ms >= f)
                && q.to.is_none_or(|x| t.closed_ms < x)
        })
        .collect())
}

pub async fn dashboard(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Query(q): Query<ViewQuery>,
) -> Result<Json<Dashboard>, ApiError> {
    let rules = load_rules(&s).await?;
    let trips = selected(&s, &q).await?;
    let pairs: Vec<(i64, &Trip)> = trips.iter().map(|(a, t)| (*a, t)).collect();
    Ok(Json(build_dashboard(
        &pairs,
        &rules,
        q.tz.clamp(-14 * 60, 14 * 60),
        10,
    )))
}

pub async fn trips(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Query(q): Query<ViewQuery>,
) -> Result<Json<Vec<TripRow>>, ApiError> {
    let rules = load_rules(&s).await?;
    let trips = selected(&s, &q).await?;
    let refs: Vec<&Trip> = trips.iter().map(|(_, t)| t).collect();
    let tags = tag_rules(&refs, &rules, q.tz.clamp(-14 * 60, 14 * 60));
    let mut rows: Vec<TripRow> = trips
        .iter()
        .zip(tags)
        .map(|((a, t), tg)| trip_row(*a, t, tg))
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.closed_ms));
    Ok(Json(rows))
}

pub async fn live(_: Authed, State(s): State<Arc<AppState>>) -> Json<Value> {
    let v = s.monitor.view.lock().expect("view lock").clone();
    Json(json!(v))
}

/// `POST /api/live/refresh`: triggers an immediate lightweight monitor pass (rate-limited to once per 2 s).
pub async fn live_refresh(_: Authed, State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({"ok": true, "triggered": s.monitor.request_refresh()}))
}

/// `GET /api/live/stream`: Server-Sent Events for the Live panel (snapshot, mark deltas, alerts).
/// Keeps the monitor's viewer count incremented while connected.
pub async fn live_stream(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> axum::response::sse::Sse<
    impl futures_util::Stream<Item = Result<axum::response::sse::Event, std::convert::Infallible>>,
> {
    use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
    use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
    use tokio_stream::wrappers::BroadcastStream;

    // Enter viewer count and subscribe BEFORE reading the initial snapshot so no update is missed.
    let guard = s.monitor.viewer_enter();
    let rx = s.monitor.subscribe();
    let initial = s
        .monitor
        .view
        .lock()
        .expect("view lock")
        .clone()
        .map(|view| crate::monitor::LiveStreamMsg::Snapshot {
            view,
            risk: s.monitor.current_risks(),
        });
    let state = s.clone();
    let stream = futures_util::stream::unfold(
        (Some(initial), BroadcastStream::new(rx), guard, state),
        |(mut init, mut rx, guard, state)| async move {
            use futures_util::StreamExt;
            if let Some(first) = init.take().flatten() {
                let data = serde_json::to_string(&first).unwrap_or_default();
                return Some((
                    Ok(SseEvent::default().data(data)),
                    (Some(None), rx, guard, state),
                ));
            }
            loop {
                match rx.next().await {
                    Some(Ok(msg)) => {
                        let data = serde_json::to_string(&msg).unwrap_or_default();
                        return Some((
                            Ok(SseEvent::default().data(data)),
                            (Some(None), rx, guard, state),
                        ));
                    }
                    Some(Err(BroadcastStreamRecvError::Lagged(_))) => {
                        let snap = state.monitor.view.lock().expect("view lock").clone();
                        if let Some(view) = snap {
                            let msg = crate::monitor::LiveStreamMsg::Snapshot {
                                view,
                                risk: state.monitor.current_risks(),
                            };
                            let data = serde_json::to_string(&msg).unwrap_or_default();
                            return Some((
                                Ok(SseEvent::default().data(data)),
                                (Some(None), rx, guard, state),
                            ));
                        }
                    }
                    None => return None,
                }
            }
        },
    );
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(std::time::Duration::from_secs(15))
            .text("heartbeat"),
    )
}

#[derive(Deserialize)]
pub struct AlertQuery {
    #[serde(default)]
    before: Option<i64>,
}

pub async fn alerts(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Query(q): Query<AlertQuery>,
) -> Result<Json<Value>, ApiError> {
    let rows: Vec<(i64, i64, String, String, Option<String>, String)> = sqlx::query_as(
        "SELECT id, ts, rule, text, advice, message FROM alerts WHERE id < ? ORDER BY id DESC LIMIT 100",
    )
    .bind(q.before.unwrap_or(i64::MAX))
    .fetch_all(&s.db)
    .await?;
    // `text` is as it was sent (in the alert language); `msg_key` + `params` let the page show it in its own
    // language. Alerts the browser cannot render (another engine, an older row) fall back to `text`.
    Ok(Json(json!(rows
        .into_iter()
        .map(|(id, ts, rule, text, advice, message)| {
            let m = serde_json::from_str::<sealpilot_core::live::Message>(&message).ok();
            json!({"id": id, "ts": ts, "rule": rule, "text": text, "advice": advice,
                "msg_key": m.as_ref().map(|m| m.key()), "params": m.as_ref().map(|m| m.params())})
        })
        .collect::<Vec<_>>())))
}

/// Today's report so far, as it would be sent.
pub async fn report_preview(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Result<Json<Value>, ApiError> {
    let rules = load_rules(&s).await?;
    let text = crate::monitor::build_report(&s, &rules, crate::now_ms())
        .await
        .map_err(|e| {
            tracing::error!("report: {e:#}");
            ApiError::internal()
        })?;
    // The preview shows the AI note too, so the user sees what will be sent.
    let text = crate::monitor::with_ai_note(&s, &rules, crate::now_ms(), text).await;
    Ok(Json(json!({"text": text})))
}

/// Send today's report now (it is still sent at the usual time).
pub async fn report_send(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Result<Json<Value>, ApiError> {
    let rules = load_rules(&s).await?;
    let text = crate::monitor::build_report(&s, &rules, crate::now_ms())
        .await
        .map_err(|e| {
            tracing::error!("report: {e:#}");
            ApiError::internal()
        })?;
    let text = crate::monitor::with_ai_note(&s, &rules, crate::now_ms(), text).await;
    let n = crate::alert_sink::deliver(&s, "SealPilot", &text).await;
    Ok(Json(json!({"delivered": n, "text": text})))
}

#[derive(Deserialize)]
pub struct CandleQuery {
    account: i64,
    inst: String,
    base: String,
    from: i64,
    to: i64,
}

/// Public candles around a trade (market data only, no keys), for the trade chart.
pub async fn candles(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Query(q): Query<CandleQuery>,
) -> Result<Json<sealpilot_kernel::exchange::Candles>, ApiError> {
    let venue: Option<String> = sqlx::query_scalar("SELECT exchange FROM accounts WHERE id = ?")
        .bind(q.account)
        .fetch_optional(&s.db)
        .await?;
    let venue = venue.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such account"))?;
    // Stock brokers: no candles yet, and a ticker is not a coin, so the OKX perpetual of the same name would be
    // the wrong chart.
    if venue == "tastytrade" {
        return Ok(Json(sealpilot_kernel::exchange::Candles {
            source: venue,
            inst: q.inst,
            bar_ms: 0,
            rows: Vec::new(),
        }));
    }
    // The venue's own candles first for Binance, Bitget, Deribit, Coinbase and Kraken trades, then the coin's OKX
    // perpetual.
    let now = crate::now_ms();
    let mut first_err = None;
    if matches!(
        venue.as_str(),
        "binance" | "bitget" | "deribit" | "coinbase" | "kraken"
    ) {
        if let Some(a) = crate::api::adapter(&s, &venue) {
            match a.candles(&venue, &q.inst, &q.base, q.from, q.to, now).await {
                Ok(c) if !c.rows.is_empty() => return Ok(Json(c)),
                Ok(_) => {}
                Err(e) => first_err = Some(e),
            }
        }
    }
    let okx = crate::api::adapter(&s, "okx").ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "candles come from the exchange.okx plugin, which is off",
        )
    })?;
    match okx
        .candles(&venue, &q.inst, &q.base, q.from, q.to, now)
        .await
    {
        Ok(c) => Ok(Json(c)),
        Err(e) => {
            let e = first_err.unwrap_or(e);
            Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                match e.downcast_ref::<sealpilot_kernel::exchange::AdapterError>() {
                    Some(a) => a.to_string(),
                    None => format!("{e:#}"),
                },
            ))
        }
    }
}

#[derive(Deserialize)]
pub struct TradeQuery {
    account: i64,
    key: String,
    #[serde(default)]
    tz: i32,
}

/// One trade's fills, for the trade detail view.
pub async fn trade_fills(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Query(q): Query<TradeQuery>,
) -> Result<Json<Value>, ApiError> {
    let trips = sync::load_trips(&s, q.account).await.map_err(|e| {
        tracing::error!("load trips: {e:#}");
        ApiError::internal()
    })?;
    let t = trips
        .iter()
        .find(|t| t.key == q.key)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such trade"))?;
    let fills = fills_of(&s, q.account, t, q.tz.clamp(-14 * 60, 14 * 60))
        .await
        .map_err(|e| {
            tracing::error!("fills: {e:#}");
            ApiError::internal()
        })?;
    Ok(Json(json!({"fills": fills})))
}

type FillRow = (i64, String, String, f64, f64, f64, f64, bool);

fn round(x: f64, d: i32) -> f64 {
    let m = 10f64.powi(d);
    // + 0.0 turns -0.0 into 0.0.
    (x * m).round() / m + 0.0
}

/// Fills of one trade (same instrument, within its open–close window), oldest first, at most 200.
async fn fills_of(s: &AppState, account: i64, t: &Trip, tz: i32) -> anyhow::Result<Vec<Value>> {
    let rows: Vec<FillRow> = sqlx::query_as(
        "SELECT ts, side, pos_side, px, qty, fee, realized, maker FROM fills
         WHERE account_id = ? AND inst = ? AND ts >= ? AND ts <= ? ORDER BY ts LIMIT 200",
    )
    .bind(account)
    .bind(&t.inst)
    .bind(t.opened_ms)
    .bind(t.closed_ms)
    .fetch_all(&s.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(ts, side, pos, px, qty, fee, realized, maker)| {
            json!({
                "ts": ts, "time": sealpilot_core::query::local_time(ts, tz), "side": side, "pos_side": pos,
                "px": px, "qty": qty, "fee_usd": round(fee, 4), "realized_usd": round(realized, 2), "maker": maker,
            })
        })
        .collect())
}
