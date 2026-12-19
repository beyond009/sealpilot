//! Pulling history into SQLite and rebuilding trades.

use crate::{now_ms, AppState};
use anyhow::{anyhow, bail, Context, Result};
use sealpilot_core::trips::attach_facts;
use sealpilot_core::{build_trips, Fill, Income, IncomeKind, PosSide, Side, Trip};
use sealpilot_exchange::files::Parsed;
use sealpilot_exchange::history::{
    binance_fill, binance_income_row, okx_fill, okx_trip, BinanceFutures,
};
use sealpilot_exchange::LocalKeys;
use std::collections::BTreeSet;
use std::sync::Arc;

const DAY: i64 = 86_400_000;
/// First sync of a Binance account: how far back the API is asked (it keeps about six months of fills).
const BINANCE_FIRST_SYNC_DAYS: i64 = 180;
/// Binance USDⓈ-M futures launched in September 2019.
const BINANCE_FUTURES_START: i64 = 1_567_296_000_000;

pub struct AccountRow {
    pub id: i64,
    pub kind: String,
    pub secret: String,
    pub income_cursor: Option<i64>,
}

pub async fn account(state: &AppState, id: i64) -> Result<AccountRow> {
    let r: Option<(i64, String, String, Option<i64>)> =
        sqlx::query_as("SELECT id, account_kind, secret, income_cursor FROM accounts WHERE id = ?")
            .bind(id)
            .fetch_optional(&state.db)
            .await?;
    let (id, kind, secret, income_cursor) = r.ok_or_else(|| anyhow!("no such account"))?;
    Ok(AccountRow {
        id,
        kind,
        secret,
        income_cursor,
    })
}

fn creds(state: &AppState, a: &AccountRow) -> Result<LocalKeys> {
    let plain = state.sealer.open(&format!("account:{}", a.id), &a.secret)?;
    Ok(LocalKeys {
        account: a.id,
        creds: serde_json::from_slice(&plain)?,
    })
}

/// Start a sync in the background unless one is already running for the account.
pub fn spawn_sync(state: Arc<AppState>, id: i64) -> bool {
    {
        let mut running = state.syncing.lock().expect("sync lock");
        if !running.insert(id) {
            return false;
        }
    }
    tokio::spawn(async move {
        let r = sync_account(&state, id).await;
        let err = r.as_ref().err().map(|e| format!("{e:#}"));
        if let Some(e) = &err {
            tracing::warn!("sync of account {id} failed: {e}");
        }
        let _ = sqlx::query("UPDATE accounts SET sync_error = ?, last_sync_at = CASE WHEN ? IS NULL THEN ? ELSE last_sync_at END WHERE id = ?")
            .bind(&err)
            .bind(&err)
            .bind(now_ms())
            .bind(id)
            .execute(&state.db)
            .await;
        state.syncing.lock().expect("sync lock").remove(&id);
    });
    true
}

pub async fn sync_account(state: &AppState, id: i64) -> Result<()> {
    let a = account(state, id).await?;
    let c = creds(state, &a)?;
    match a.kind.as_str() {
        "okx" => sync_okx(state, &a, &c).await,
        "bybit" => sync_bybit(state, &a, &c).await,
        "gate" => sync_gate(state, &a, &c).await,
        "hyperliquid" => sync_hyperliquid(state, &a, &c).await,
        k => match BinanceFutures::from_kind(k) {
            Some(v) => sync_binance(state, &a, &c, v).await,
            None => bail!("this account has no futures history to sync ({k})"),
        },
    }
}

async fn sync_okx(state: &AppState, a: &AccountRow, c: &LocalKeys) -> Result<()> {
    let ex = &state.exchange;
    let contracts = ex.okx_contracts().await.context("OKX instruments")?;
    // Re-read the last day of positions: a position closed partly may be updated after the previous sync.
    let last: Option<i64> = sqlx::query_scalar(
        "SELECT MAX(closed_ms) FROM trips WHERE account_id = ? AND source = 'okx'",
    )
    .bind(a.id)
    .fetch_one(&state.db)
    .await?;
    let positions = ex
        .okx_positions_history(c, last.map(|l| l - DAY).unwrap_or(0))
        .await
        .context("OKX positions history")?;
    let last_fill: Option<i64> =
        sqlx::query_scalar("SELECT MAX(ts) FROM fills WHERE account_id = ?")
            .bind(a.id)
            .fetch_one(&state.db)
            .await?;
    let fills = ex
        .okx_fills(c, last_fill.unwrap_or(0))
        .await
        .context("OKX fills")?;
    let fills: Vec<Fill> = fills.iter().map(|r| okx_fill(r, &contracts)).collect();
    insert_fills(state, a.id, &fills).await?;
    let trips: Vec<Trip> = positions.iter().map(|r| okx_trip(r, &contracts)).collect();
    // Fill facts for every OKX trade that has fills (OKX keeps three months of fills).
    let all_fills = load_fills(state, a.id).await?;
    let mut all_trips = load_trips(state, a.id).await?;
    for t in trips {
        match all_trips.iter_mut().find(|x| x.key == t.key) {
            Some(x) => *x = t,
            None => all_trips.push(t),
        }
    }
    let with_facts = attach_facts(all_trips, &all_fills);
    save_trips(state, a.id, "okx", &with_facts, false).await
}

/// First sync of a Bybit account: Bybit keeps two years of transaction log.
const BYBIT_FIRST_SYNC_DAYS: i64 = 730;
/// First sync of a Gate account.
const GATE_FIRST_SYNC_DAYS: i64 = 365;

async fn sync_bybit(state: &AppState, a: &AccountRow, c: &LocalKeys) -> Result<()> {
    use sealpilot_exchange::bybit::{bybit_fill, bybit_income};
    let started = now_ms();
    let since = a
        .income_cursor
        .map(|t| t - DAY)
        .unwrap_or(started - BYBIT_FIRST_SYNC_DAYS * DAY);
    let (rows, makers, liqs) = state
        .exchange
        .bybit_history(c, since, started)
        .await
        .context("Bybit transaction log")?;
    let fills: Vec<Fill> = rows.iter().filter_map(|r| bybit_fill(r, &makers)).collect();
    insert_fills(state, a.id, &fills).await?;
    let income: Vec<(Income, String)> =
        rows.iter().filter_map(|r| bybit_income(r, &liqs)).collect();
    insert_income(state, a.id, &income).await?;
    sqlx::query("UPDATE accounts SET income_cursor = ? WHERE id = ?")
        .bind(started)
        .bind(a.id)
        .execute(&state.db)
        .await?;
    rebuild_binance(state, a.id).await
}

async fn sync_hyperliquid(state: &AppState, a: &AccountRow, c: &LocalKeys) -> Result<()> {
    use sealpilot_exchange::hyperliquid::{hl_fill, hl_income};
    let ex = &state.exchange;
    let last_fill: Option<i64> =
        sqlx::query_scalar("SELECT MAX(ts) FROM fills WHERE account_id = ?")
            .bind(a.id)
            .fetch_one(&state.db)
            .await?;
    let fills = ex
        .hl_fills(&c.creds.key, last_fill.unwrap_or(0))
        .await
        .context("Hyperliquid fills")?;
    let last_funding: Option<i64> =
        sqlx::query_scalar("SELECT MAX(ts) FROM income WHERE account_id = ? AND kind = 'funding'")
            .bind(a.id)
            .fetch_one(&state.db)
            .await?;
    // Funding goes back further than the fills Hyperliquid keeps; start where the fills start.
    let first_fill = fills
        .first()
        .and_then(|f| f.get("time"))
        .and_then(|t| t.as_i64())
        .unwrap_or(now_ms());
    let funding_from = last_funding.map(|t| t + 1).unwrap_or(first_fill - 30 * DAY);
    let funding = ex
        .hl_funding(&c.creds.key, funding_from)
        .await
        .context("Hyperliquid funding")?;
    insert_fills(state, a.id, &fills.iter().map(hl_fill).collect::<Vec<_>>()).await?;
    insert_income(state, a.id, &hl_income(&funding, &fills)).await?;
    rebuild_binance(state, a.id).await
}

async fn sync_gate(state: &AppState, a: &AccountRow, c: &LocalKeys) -> Result<()> {
    use sealpilot_exchange::gate::{gate_fill, gate_trip};
    let ex = &state.exchange;
    let now = now_ms();
    let m = ex.gate_multipliers().await.context("Gate contracts")?;
    let last: Option<i64> = sqlx::query_scalar(
        "SELECT MAX(closed_ms) FROM trips WHERE account_id = ? AND source = 'gate'",
    )
    .bind(a.id)
    .fetch_one(&state.db)
    .await?;
    let first = now - GATE_FIRST_SYNC_DAYS * DAY;
    let closes = ex
        .gate_position_closes(c, last.map(|l| l - DAY).unwrap_or(first), now)
        .await
        .context("Gate closed positions")?;
    let last_fill: Option<i64> =
        sqlx::query_scalar("SELECT MAX(ts) FROM fills WHERE account_id = ?")
            .bind(a.id)
            .fetch_one(&state.db)
            .await?;
    let fills = ex
        .gate_fills(c, last_fill.map(|t| t + 1).unwrap_or(first), now)
        .await
        .context("Gate fills")?;
    insert_fills(
        state,
        a.id,
        &fills.iter().map(|r| gate_fill(r, &m)).collect::<Vec<_>>(),
    )
    .await?;
    let all_fills = load_fills(state, a.id).await?;
    let mut all_trips = load_trips(state, a.id).await?;
    for t in closes.iter().map(|r| gate_trip(r, &m)) {
        match all_trips.iter_mut().find(|x| x.key == t.key) {
            Some(x) => *x = t,
            None => all_trips.push(t),
        }
    }
    save_trips(
        state,
        a.id,
        "gate",
        &attach_facts(all_trips, &all_fills),
        false,
    )
    .await
}

async fn sync_binance(
    state: &AppState,
    a: &AccountRow,
    c: &LocalKeys,
    v: BinanceFutures,
) -> Result<()> {
    let ex = &state.exchange;
    let started = now_ms();
    let since = a
        .income_cursor
        .map(|t| t - DAY)
        .unwrap_or(started - BINANCE_FIRST_SYNC_DAYS * DAY);
    let income = ex
        .binance_income(c, v, since, started)
        .await
        .context("Binance income")?;
    let symbols: BTreeSet<String> = income
        .iter()
        .filter(|r| {
            matches!(
                r.get("incomeType").and_then(|x| x.as_str()),
                Some("REALIZED_PNL" | "COMMISSION")
            )
        })
        .filter_map(|r| r.get("symbol").and_then(|x| x.as_str()).map(str::to_string))
        .filter(|s| !s.is_empty())
        .collect();
    let rows: Vec<(Income, String)> = income.iter().filter_map(binance_income_row).collect();
    insert_income(state, a.id, &rows).await?;
    for s in &symbols {
        let last: Option<i64> =
            sqlx::query_scalar("SELECT MAX(ts) FROM fills WHERE account_id = ? AND inst = ?")
                .bind(a.id)
                .bind(s)
                .fetch_one(&state.db)
                .await?;
        let from = last.map(|t| t + 1).unwrap_or(since).max(since);
        let trades = ex
            .binance_user_trades(c, v, s, from, started)
            .await
            .with_context(|| format!("Binance fills of {s}"))?;
        let fills: Vec<Fill> = trades.iter().map(binance_fill).collect();
        insert_fills(state, a.id, &fills).await?;
    }
    sqlx::query("UPDATE accounts SET income_cursor = ? WHERE id = ?")
        .bind(started)
        .bind(a.id)
        .execute(&state.db)
        .await?;
    rebuild_binance(state, a.id).await
}

/// Rebuild the trades of a fill-based account from everything stored.
pub async fn rebuild_binance(state: &AppState, id: i64) -> Result<()> {
    let fills = load_fills(state, id).await?;
    let income = load_income(state, id).await?;
    let trips = build_trips(&fills, &income);
    save_trips(state, id, "fills", &trips, true).await
}

/// Store fills and income from history files, then rebuild.
pub async fn import_parsed(state: &AppState, id: i64, p: &Parsed) -> Result<(usize, usize)> {
    let a = account(state, id).await?;
    if BinanceFutures::from_kind(&a.kind).is_none() {
        bail!("history files are supported for Binance futures accounts only");
    }
    let nf = insert_fills(state, id, &p.fills).await?;
    let ni = insert_income(state, id, &p.income).await?;
    rebuild_binance(state, id).await?;
    Ok((nf, ni))
}

async fn insert_fills(state: &AppState, id: i64, fills: &[Fill]) -> Result<usize> {
    let mut tx = state.db.begin().await?;
    let mut n = 0;
    for f in fills {
        if f.trade_id.is_empty() || f.inst.is_empty() {
            continue;
        }
        n += sqlx::query(
            "INSERT OR IGNORE INTO fills (account_id, inst, trade_id, ts, side, pos_side, px, qty, fee, realized, maker, order_id)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(&f.inst)
        .bind(&f.trade_id)
        .bind(f.ts)
        .bind(if f.side == Side::Buy { "buy" } else { "sell" })
        .bind(match f.pos_side {
            PosSide::Both => "both",
            PosSide::Long => "long",
            PosSide::Short => "short",
        })
        .bind(f.px)
        .bind(f.qty)
        .bind(f.fee)
        .bind(f.realized)
        .bind(f.maker)
        .bind(&f.order_id)
        .execute(&mut *tx)
        .await?
        .rows_affected() as usize;
    }
    tx.commit().await?;
    Ok(n)
}

async fn insert_income(state: &AppState, id: i64, rows: &[(Income, String)]) -> Result<usize> {
    let mut tx = state.db.begin().await?;
    let mut n = 0;
    for (i, tx_id) in rows {
        n += sqlx::query("INSERT OR IGNORE INTO income (account_id, ts, ts_sec, kind, inst, amount, tx_id) VALUES (?, ?, ?, ?, ?, ?, ?)")
            .bind(id)
            .bind(i.ts)
            .bind(i.ts.div_euclid(1000))
            .bind(match i.kind {
                IncomeKind::Funding => "funding",
                IncomeKind::LiquidationFee => "liquidation_fee",
                IncomeKind::Other => "other",
            })
            .bind(&i.inst)
            .bind(i.amount)
            .bind(tx_id)
            .execute(&mut *tx)
            .await?
            .rows_affected() as usize;
    }
    tx.commit().await?;
    Ok(n)
}

type FillRow = (
    String,
    String,
    i64,
    String,
    String,
    f64,
    f64,
    f64,
    f64,
    bool,
    String,
);

pub async fn load_fills(state: &AppState, id: i64) -> Result<Vec<Fill>> {
    let rows: Vec<FillRow> = sqlx::query_as(
        "SELECT inst, trade_id, ts, side, pos_side, px, qty, fee, realized, maker, order_id FROM fills WHERE account_id = ? ORDER BY ts",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(inst, trade_id, ts, side, pos_side, px, qty, fee, realized, maker, order_id)| Fill {
                inst,
                ts,
                side: if side == "sell" {
                    Side::Sell
                } else {
                    Side::Buy
                },
                pos_side: match pos_side.as_str() {
                    "long" => PosSide::Long,
                    "short" => PosSide::Short,
                    _ => PosSide::Both,
                },
                px,
                qty,
                fee,
                realized,
                maker,
                trade_id,
                order_id,
            },
        )
        .collect())
}

async fn load_income(state: &AppState, id: i64) -> Result<Vec<Income>> {
    let rows: Vec<(i64, String, String, f64)> =
        sqlx::query_as("SELECT ts, kind, inst, amount FROM income WHERE account_id = ?")
            .bind(id)
            .fetch_all(&state.db)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(ts, kind, inst, amount)| Income {
            ts,
            kind: match kind.as_str() {
                "funding" => IncomeKind::Funding,
                "liquidation_fee" => IncomeKind::LiquidationFee,
                _ => IncomeKind::Other,
            },
            inst,
            amount,
        })
        .collect())
}

pub async fn load_trips(state: &AppState, id: i64) -> Result<Vec<Trip>> {
    let rows: Vec<String> = sqlx::query_scalar("SELECT data FROM trips WHERE account_id = ?")
        .bind(id)
        .fetch_all(&state.db)
        .await?;
    rows.iter().map(|d| Ok(serde_json::from_str(d)?)).collect()
}

/// All trades of all accounts, with their account id.
pub async fn load_all_trips(state: &AppState) -> Result<Vec<(i64, Trip)>> {
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT account_id, data FROM trips ORDER BY opened_ms")
            .fetch_all(&state.db)
            .await?;
    rows.into_iter()
        .map(|(a, d)| Ok((a, serde_json::from_str(&d)?)))
        .collect()
}

/// Write trades; `replace` first deletes the account's trades of this source (a full rebuild).
async fn save_trips(
    state: &AppState,
    id: i64,
    source: &str,
    trips: &[Trip],
    replace: bool,
) -> Result<()> {
    let mut tx = state.db.begin().await?;
    if replace {
        sqlx::query("DELETE FROM trips WHERE account_id = ? AND source = ?")
            .bind(id)
            .bind(source)
            .execute(&mut *tx)
            .await?;
    }
    for t in trips {
        sqlx::query(
            "INSERT INTO trips (account_id, key, source, opened_ms, closed_ms, net, data) VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (account_id, key) DO UPDATE SET opened_ms = excluded.opened_ms, closed_ms = excluded.closed_ms,
             net = excluded.net, data = excluded.data",
        )
        .bind(id)
        .bind(&t.key)
        .bind(source)
        .bind(t.opened_ms)
        .bind(t.closed_ms)
        .bind(t.net)
        .bind(serde_json::to_string(t)?)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

// ---------------------------------------------------------------- Binance full history (async downloads)

/// Walk back a year at a time with Binance's history downloads until a year has no fills.
/// Each request is recorded before waiting, and a restart resumes waiting for recorded requests.
pub fn spawn_full_history(state: Arc<AppState>, id: i64) -> bool {
    {
        let mut running = state.history_running.lock().expect("history lock");
        if !running.insert(id) {
            return false;
        }
    }
    tokio::spawn(async move {
        if let Err(e) = full_history(&state, id).await {
            tracing::warn!("history download for account {id} stopped: {e:#}");
            let _ = sqlx::query("INSERT INTO history_jobs (account_id, kind, start_ms, end_ms, status, message, requested_at) VALUES (?, 'note', 0, 0, 'stopped', ?, ?)")
                .bind(id)
                .bind(format!("{e:#}"))
                .bind(now_ms())
                .execute(&state.db)
                .await;
        }
        state
            .history_running
            .lock()
            .expect("history lock")
            .remove(&id);
    });
    true
}

const YEAR: i64 = 365 * DAY;

async fn full_history(state: &AppState, id: i64) -> Result<()> {
    let a = account(state, id).await?;
    let v = BinanceFutures::from_kind(&a.kind)
        .ok_or_else(|| anyhow!("only Binance futures accounts have history downloads"))?;
    let c = creds(state, &a)?;
    let mut end = now_ms();
    loop {
        let start = (end - YEAR + 1).max(BINANCE_FUTURES_START);
        if end <= BINANCE_FUTURES_START {
            return Ok(());
        }
        let trade_rows = job(state, &a, &c, v, "trade", start, end).await?;
        job(state, &a, &c, v, "income", start, end).await?;
        rebuild_binance(state, id).await?;
        if trade_rows == 0 {
            return Ok(());
        }
        end = start - 1;
    }
}

/// One download: reuse a recorded request for this period if there is one, else ask once.
async fn job(
    state: &AppState,
    a: &AccountRow,
    c: &LocalKeys,
    v: BinanceFutures,
    kind: &str,
    start: i64,
    end: i64,
) -> Result<usize> {
    let existing: Option<(i64, Option<String>, String, Option<i64>)> = sqlx::query_as(
        "SELECT id, download_id, status, rows FROM history_jobs WHERE account_id = ? AND kind = ? AND end_ms >= ? AND start_ms <= ? AND status != 'failed' ORDER BY id DESC LIMIT 1",
    )
    .bind(a.id)
    .bind(kind)
    .bind(end - DAY)
    .bind(start + DAY)
    .fetch_optional(&state.db)
    .await?;
    let (job_id, download_id) = match existing {
        Some((_, _, status, rows)) if status == "done" => return Ok(rows.unwrap_or(0) as usize),
        Some((jid, Some(did), _, _)) => (jid, did),
        _ => {
            let did = state
                .exchange
                .binance_async_request(c, v, kind, start, end)
                .await;
            let did = match did {
                Ok(d) => d,
                Err(e) => {
                    sqlx::query("INSERT INTO history_jobs (account_id, kind, start_ms, end_ms, status, message, requested_at) VALUES (?, ?, ?, ?, 'failed', ?, ?)")
                        .bind(a.id)
                        .bind(kind)
                        .bind(start)
                        .bind(end)
                        .bind(e.to_string())
                        .bind(now_ms())
                        .execute(&state.db)
                        .await?;
                    bail!("Binance refused the download request ({e}); it allows only a few per month");
                }
            };
            let jid = sqlx::query("INSERT INTO history_jobs (account_id, kind, start_ms, end_ms, download_id, status, requested_at) VALUES (?, ?, ?, ?, ?, 'waiting', ?)")
                .bind(a.id)
                .bind(kind)
                .bind(start)
                .bind(end)
                .bind(&did)
                .bind(now_ms())
                .execute(&state.db)
                .await?
                .last_insert_rowid();
            (jid, did)
        }
    };
    // Binance prepares the file within minutes; give it up to an hour.
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        if let Some(url) = state
            .exchange
            .binance_async_url(c, v, kind, &download_id)
            .await?
        {
            let bytes = state.exchange.download(&url).await?;
            let parsed = sealpilot_exchange::files::parse_binance_file("download.zip", &bytes)?;
            let rows = if kind == "trade" {
                parsed.fills.len()
            } else {
                parsed.income.len()
            };
            insert_fills(state, a.id, &parsed.fills).await?;
            insert_income(state, a.id, &parsed.income).await?;
            sqlx::query("UPDATE history_jobs SET status = 'done', rows = ? WHERE id = ?")
                .bind(rows as i64)
                .bind(job_id)
                .execute(&state.db)
                .await?;
            return Ok(rows);
        }
    }
    bail!("Binance did not prepare the file within an hour; it is still recorded and will be picked up next time")
}

/// Hourly background sync of every account.
pub async fn scheduler(state: Arc<AppState>) {
    loop {
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM accounts WHERE account_kind IN ('okx', 'binance_pm', 'binance_um', 'bybit', 'gate', 'hyperliquid')",
        )
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
        for id in ids {
            spawn_sync(state.clone(), id);
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    }
}
