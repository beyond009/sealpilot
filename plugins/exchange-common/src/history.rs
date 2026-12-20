//! Incremental history downloads, per exchange (moved from the app's `sync.rs`). The adapter returns what is
//! new; `sync.history` stores it, merges exchange-reported trips and rebuilds fill-based trips.

use std::collections::BTreeSet;

use sealpilot_exchange::history::{binance_fill, binance_income_row, okx_fill, okx_trip};
use sealpilot_exchange::{Exchange, Keys};
use sealpilot_kernel::exchange::{ExchangeAccount, HistoryBatch, HistoryCursor};
use sealpilot_kernel::Result;

use crate::{adapter_err, fills_of, income_of, trips_of, Adapter, DAY};

/// First sync of a Binance account: how far back the API is asked (it keeps about six months of fills).
const BINANCE_FIRST_SYNC_DAYS: i64 = 180;
/// First sync of a Bybit account: Bybit keeps two years of transaction log.
const BYBIT_FIRST_SYNC_DAYS: i64 = 730;
/// First sync of a Gate account.
const GATE_FIRST_SYNC_DAYS: i64 = 365;
/// Pages of Kraken history read at most per sync (1000 executions, 500 account-log entries a page).
const KRAKEN_MAX_PAGES: usize = 500;
/// First sync of a Bitget account: Bitget keeps 90 days behind the API.
const BITGET_FIRST_SYNC_DAYS: i64 = sealpilot_exchange::bitget::BITGET_HISTORY_DAYS;

fn ctx_err(what: &'static str) -> impl Fn(sealpilot_exchange::ExchangeError) -> anyhow::Error {
    move |e| adapter_err(e).context(what)
}

pub(crate) async fn history(
    ad: &Adapter,
    a: &ExchangeAccount,
    k: &dyn Keys,
    cur: &HistoryCursor,
) -> Result<HistoryBatch> {
    let ex = &ad.client;
    let now = if cur.now_ms > 0 {
        cur.now_ms
    } else {
        ad.ctx.now_ms()
    };
    match ad.exchange {
        Exchange::Coinbase | Exchange::Tastytrade => {
            crate::replay::history(ad, a, k, cur, now).await
        }
        Exchange::Kraken => {
            use sealpilot_exchange::kraken::{kraken_fill, kraken_income};
            // Fills carry Kraken's realized result and fee; funding and liquidation fees come from the account
            // log. The first sync reads everything the history API keeps.
            let executions = ex
                .kraken_executions(
                    k,
                    cur.last_fill_ms.map(|t| t + 1).unwrap_or(0),
                    KRAKEN_MAX_PAGES,
                )
                .await
                .map_err(ctx_err("Kraken executions"))?;
            let log = ex
                .kraken_account_log(
                    k,
                    cur.income_cursor.map(|t| t - DAY).unwrap_or(0),
                    KRAKEN_MAX_PAGES,
                )
                .await
                .map_err(ctx_err("Kraken account log"))?;
            let fills: Vec<_> = executions.iter().filter_map(kraken_fill).collect();
            Ok(HistoryBatch {
                fills: fills_of(&fills)?,
                income: income_of(&kraken_income(&log))?,
                trips: Vec::new(),
                source: "fills".into(),
                income_cursor: Some(now),
            })
        }
        Exchange::Okx => {
            let contracts = ex
                .okx_contracts()
                .await
                .map_err(ctx_err("OKX instruments"))?;
            // Re-read the last day of positions: a position closed partly may be updated after the previous
            // sync.
            let positions = ex
                .okx_positions_history(k, cur.last_closed_ms.map(|l| l - DAY).unwrap_or(0))
                .await
                .map_err(ctx_err("OKX positions history"))?;
            let fills = ex
                .okx_fills(k, cur.last_fill_ms.unwrap_or(0))
                .await
                .map_err(ctx_err("OKX fills"))?;
            let fills: Vec<_> = fills.iter().map(|r| okx_fill(r, &contracts)).collect();
            let trips: Vec<_> = positions.iter().map(|r| okx_trip(r, &contracts)).collect();
            Ok(HistoryBatch {
                fills: fills_of(&fills)?,
                income: Vec::new(),
                trips: trips_of(&trips)?,
                source: "okx".into(),
                income_cursor: None,
            })
        }
        Exchange::Bybit => {
            use sealpilot_exchange::bybit::{bybit_fill, bybit_income};
            let since = cur
                .income_cursor
                .map(|t| t - DAY)
                .unwrap_or(now - BYBIT_FIRST_SYNC_DAYS * DAY);
            let (rows, makers, liqs) = ex
                .bybit_history(k, since, now)
                .await
                .map_err(ctx_err("Bybit transaction log"))?;
            let fills: Vec<_> = rows.iter().filter_map(|r| bybit_fill(r, &makers)).collect();
            let income: Vec<_> = rows.iter().filter_map(|r| bybit_income(r, &liqs)).collect();
            Ok(HistoryBatch {
                fills: fills_of(&fills)?,
                income: income_of(&income)?,
                trips: Vec::new(),
                source: "fills".into(),
                income_cursor: Some(now),
            })
        }
        Exchange::Hyperliquid => {
            use sealpilot_exchange::hyperliquid::{hl_fill, hl_income};
            let user = k.key();
            let fills = ex
                .hl_fills(user, cur.last_fill_ms.unwrap_or(0))
                .await
                .map_err(ctx_err("Hyperliquid fills"))?;
            // Funding goes back further than the fills Hyperliquid keeps; start where the fills start.
            let first_fill = fills
                .first()
                .and_then(|f| f.get("time"))
                .and_then(|t| t.as_i64())
                .unwrap_or(now);
            let funding_from = cur
                .last_funding_ms
                .map(|t| t + 1)
                .unwrap_or(first_fill - 30 * DAY);
            let funding = ex
                .hl_funding(user, funding_from)
                .await
                .map_err(ctx_err("Hyperliquid funding"))?;
            Ok(HistoryBatch {
                fills: fills_of(&fills.iter().map(hl_fill).collect::<Vec<_>>())?,
                income: income_of(&hl_income(&funding, &fills))?,
                trips: Vec::new(),
                source: "fills".into(),
                income_cursor: None,
            })
        }
        Exchange::Gate => {
            use sealpilot_exchange::gate::{gate_fill, gate_trip};
            let m = ex
                .gate_multipliers()
                .await
                .map_err(ctx_err("Gate contracts"))?;
            let first = now - GATE_FIRST_SYNC_DAYS * DAY;
            let closes = ex
                .gate_position_closes(k, cur.last_closed_ms.map(|l| l - DAY).unwrap_or(first), now)
                .await
                .map_err(ctx_err("Gate closed positions"))?;
            let fills = ex
                .gate_fills(k, cur.last_fill_ms.map(|t| t + 1).unwrap_or(first), now)
                .await
                .map_err(ctx_err("Gate fills"))?;
            let fills: Vec<_> = fills.iter().map(|r| gate_fill(r, &m)).collect();
            let trips: Vec<_> = closes.iter().map(|r| gate_trip(r, &m)).collect();
            Ok(HistoryBatch {
                fills: fills_of(&fills)?,
                income: Vec::new(),
                trips: trips_of(&trips)?,
                source: "gate".into(),
                income_cursor: None,
            })
        }
        Exchange::Bitget => {
            use sealpilot_exchange::bitget::{
                bitget_classic_fill, bitget_mark_liquidations, bitget_trip, bitget_uta_fill,
                bitget_uta_income,
            };
            let first = now - BITGET_FIRST_SYNC_DAYS * DAY + 60_000;
            let fills_from = cur.last_fill_ms.map(|t| t + 1).unwrap_or(first).max(first);
            match Adapter::bitget(a)? {
                sealpilot_exchange::bitget::BitgetAccount::Classic => {
                    // Closed positions carry their fees and funding; re-read the last day, as OKX.
                    let closed_from = cur
                        .last_closed_ms
                        .map(|l| l - DAY)
                        .unwrap_or(first)
                        .max(first);
                    let closes = ex
                        .bitget_classic_positions_history(k, closed_from, now)
                        .await
                        .map_err(ctx_err("Bitget closed positions"))?;
                    // Fills from where the re-read positions start too, to mark liquidations on them.
                    let raw = ex
                        .bitget_classic_fills(k, fills_from.min(closed_from), now)
                        .await
                        .map_err(ctx_err("Bitget fills"))?;
                    let mut trips: Vec<_> = closes.iter().map(bitget_trip).collect();
                    bitget_mark_liquidations(&mut trips, &raw);
                    let fills: Vec<_> = raw.iter().map(bitget_classic_fill).collect();
                    Ok(HistoryBatch {
                        fills: fills_of(&fills)?,
                        income: Vec::new(),
                        trips: trips_of(&trips)?,
                        source: "bitget".into(),
                        income_cursor: None,
                    })
                }
                sealpilot_exchange::bitget::BitgetAccount::Unified => {
                    let income_from = cur
                        .income_cursor
                        .map(|t| t - DAY)
                        .unwrap_or(first)
                        .max(first);
                    let fills = ex
                        .bitget_uta_fills(k, fills_from, now)
                        .await
                        .map_err(ctx_err("Bitget fills"))?;
                    let records = ex
                        .bitget_uta_records(k, income_from, now)
                        .await
                        .map_err(ctx_err("Bitget financial records"))?;
                    let fills: Vec<_> = fills.iter().map(bitget_uta_fill).collect();
                    let income: Vec<_> = records.iter().filter_map(bitget_uta_income).collect();
                    Ok(HistoryBatch {
                        fills: fills_of(&fills)?,
                        income: income_of(&income)?,
                        trips: Vec::new(),
                        source: "fills".into(),
                        income_cursor: Some(now),
                    })
                }
            }
        }
        Exchange::Deribit => {
            use sealpilot_exchange::deribit::deribit_first_sync;
            let first = deribit_first_sync(now);
            let fills_from = cur.last_fill_ms.map(|t| t + 1).unwrap_or(first);
            let income_from = cur.income_cursor.map(|t| t - DAY).unwrap_or(first);
            let (fills, income) = ex
                .deribit_history(k, fills_from, income_from, now)
                .await
                .map_err(ctx_err("Deribit trades and transaction log"))?;
            Ok(HistoryBatch {
                fills: fills_of(&fills)?,
                income: income_of(&income)?,
                trips: Vec::new(),
                source: "fills".into(),
                income_cursor: Some(now),
            })
        }
        Exchange::Binance => {
            let v = Adapter::binance(a).map_err(|_| {
                anyhow::anyhow!("this account has no futures history to sync ({})", a.kind)
            })?;
            let since = cur
                .income_cursor
                .map(|t| t - DAY)
                .unwrap_or(now - BINANCE_FIRST_SYNC_DAYS * DAY);
            let income = ex
                .binance_income(k, v, since, now)
                .await
                .map_err(ctx_err("Binance income"))?;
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
            let rows: Vec<_> = income.iter().filter_map(binance_income_row).collect();
            let mut fills = Vec::new();
            for s in &symbols {
                let from = cur
                    .last_fill_by_inst
                    .get(s)
                    .map(|t| t + 1)
                    .unwrap_or(since)
                    .max(since);
                let trades = ex
                    .binance_user_trades(k, v, s, from, now)
                    .await
                    .map_err(|e| adapter_err(e).context(format!("Binance fills of {s}")))?;
                fills.extend(trades.iter().map(binance_fill));
            }
            Ok(HistoryBatch {
                fills: fills_of(&fills)?,
                income: income_of(&rows)?,
                trips: Vec::new(),
                source: "fills".into(),
                income_cursor: Some(now),
            })
        }
    }
}
