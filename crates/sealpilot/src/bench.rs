//! Random-entry benchmark for the running trial: in the background, each counted trade is compared
//! once with random entries near it (sealpilot_core::bench), from public OKX candles. A trade is
//! worked out when the prices for three days after it exist.

use crate::{now_ms, AppState};
use sealpilot_core::bench::{bar_for, control_return, seed, window, SPREAD_MS};
use sealpilot_core::trial::{counted, Bench};
use sealpilot_core::Trip;
use sealpilot_exchange::ExchangeError;
use std::sync::Arc;
use std::time::Duration;

/// Trades worked out per pass; a pass runs every few minutes.
const PER_PASS: usize = 15;

pub async fn load(s: &AppState) -> Bench {
    let rows: Vec<(i64, String, Option<f64>)> =
        sqlx::query_as("SELECT account_id, trip_key, control FROM trade_benchmarks")
            .fetch_all(&s.db)
            .await
            .unwrap_or_default();
    rows.into_iter().map(|(a, k, c)| ((a, k), c)).collect()
}

/// The OKX perpetual of the trade's coin: the trade's own for an OKX account, else COIN-USDT-SWAP.
/// Returns are ratios, so a "1000PEPE"-style contract would need no scaling; OKX simply has none.
fn okx_inst(t: &Trip) -> String {
    if t.inst.ends_with("-SWAP") {
        t.inst.clone()
    } else {
        format!("{}-USDT-SWAP", t.base.to_uppercase())
    }
}

/// Candles from the cache when it holds the whole window, else from OKX (and kept).
async fn candles(
    s: &AppState,
    inst: &str,
    bar: i64,
    start: i64,
    end: i64,
) -> Result<Vec<[f64; 6]>, ExchangeError> {
    let cached: Vec<(i64, f64, f64, f64, f64)> = sqlx::query_as(
        "SELECT ts, open, high, low, close FROM candle_cache WHERE inst = ? AND bar_ms = ? AND ts >= ? AND ts < ? ORDER BY ts",
    )
    .bind(inst)
    .bind(bar)
    .bind(start)
    .bind(end)
    .fetch_all(&s.db)
    .await
    .unwrap_or_default();
    let expected = ((end - start) / bar) as usize;
    if cached.len() * 100 >= expected * 98 {
        return Ok(cached
            .into_iter()
            .map(|(t, o, h, l, c)| [t as f64, o, h, l, c, 0.0])
            .collect());
    }
    let rows = s.exchange.okx_range(inst, bar, start, end).await?;
    if let Ok(mut tx) = s.db.begin().await {
        for r in &rows {
            let _ = sqlx::query("INSERT OR IGNORE INTO candle_cache (inst, bar_ms, ts, open, high, low, close) VALUES (?, ?, ?, ?, ?, ?, ?)")
                .bind(inst)
                .bind(bar)
                .bind(r[0] as i64)
                .bind(r[1])
                .bind(r[2])
                .bind(r[3])
                .bind(r[4])
                .execute(&mut *tx)
                .await;
        }
        let _ = tx.commit().await;
    }
    Ok(rows)
}

async fn store(s: &AppState, account: i64, t: &Trip, control: Option<f64>, bar: i64, note: &str) {
    let r = sqlx::query("INSERT OR REPLACE INTO trade_benchmarks (account_id, trip_key, control, bar_ms, note, computed_at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(account)
        .bind(&t.key)
        .bind(control)
        .bind(bar)
        .bind(note)
        .bind(now_ms())
        .execute(&s.db)
        .await;
    if let Err(e) = r {
        tracing::warn!("storing a trade benchmark: {e}");
    }
}

/// Work out one trade. Network trouble leaves it for the next pass.
async fn one(s: &AppState, account: i64, t: &Trip, now: i64) {
    let bar = bar_for(t);
    let (start, end) = window(t, now);
    let inst = okx_inst(t);
    match candles(s, &inst, bar, start, end).await {
        Ok(rows) => {
            let c = control_return(t, &rows, bar, seed(account, &t.key));
            let note = if c.is_some() { "" } else { "too few candles" };
            store(s, account, t, c, bar, note).await;
        }
        // The instrument does not exist on OKX: no prices to compare with.
        Err(ExchangeError::Refused(m)) if m.contains("51001") => {
            store(s, account, t, None, bar, &format!("no OKX market {inst}")).await;
        }
        Err(e) => tracing::warn!("candles for the benchmark of {inst}: {e}"),
    }
}

/// One pass: the running trial's counted trades that are ready and not worked out yet.
pub async fn pass(s: &AppState) {
    let Some(spec) = crate::trial::active_spec(s).await else {
        let _ = sqlx::query("DELETE FROM candle_cache").execute(&s.db).await;
        return;
    };
    let Ok(trips) = crate::sync::load_all_trips(s).await else {
        return;
    };
    let done = load(s).await;
    let now = now_ms();
    let waiting: Vec<&(i64, Trip)> = counted(&spec, &trips)
        .into_iter()
        .filter(|(a, t)| !done.contains_key(&(*a, t.key.clone())))
        .collect();
    let ready =
        |t: &Trip| now >= t.opened_ms + SPREAD_MS + (t.closed_ms - t.opened_ms) + bar_for(t);
    for (a, t) in waiting.iter().filter(|(_, t)| ready(t)).take(PER_PASS) {
        one(s, *a, t, now).await;
    }
    // Keep only candles a trade still waits for.
    let done = load(s).await;
    let oldest = waiting
        .iter()
        .filter(|(a, t)| !done.contains_key(&(*a, t.key.clone())))
        .map(|(_, t)| t.opened_ms - SPREAD_MS - 900_000)
        .min()
        .unwrap_or(now);
    let _ = sqlx::query("DELETE FROM candle_cache WHERE ts < ?")
        .bind(oldest)
        .execute(&s.db)
        .await;
}

pub async fn run(s: Arc<AppState>) {
    tokio::time::sleep(Duration::from_secs(45)).await;
    loop {
        pass(&s).await;
        tokio::time::sleep(Duration::from_secs(5 * 60)).await;
    }
}
