//! The kernel's data services over the app's tables: trips and fills (synced history), live positions (the
//! monitor's last view), accounts and the owner's time zone. These return everything; the kernel's
//! `Trades`/`Accounts` facades narrow them to a plugin's grants and mask labels.

use std::collections::HashMap;

use async_trait::async_trait;
use sealpilot_kernel::events::{Dir, Side, Trip};
use sealpilot_kernel::{
    AccountInfo, AccountStore, AddCounts, FillQuery, FillRecord, IncomeRecord, LivePosition,
    Locale, Result, TradeQuery, TradeStore, TripRecord,
};
use sqlx::{QueryBuilder, Sqlite, SqlitePool};

use super::StateCell;

/// `TradeStore` over `trips`, `fills` and the live monitor.
pub struct AppTrades {
    pub cell: StateCell,
}

async fn labels(db: &SqlitePool) -> Result<HashMap<i64, String>> {
    Ok(
        sqlx::query_as::<_, (i64, String)>("SELECT id, label FROM accounts")
            .fetch_all(db)
            .await?
            .into_iter()
            .collect(),
    )
}

/// `WHERE …` for the filters SQL can apply; `col_ts` is the time column.
fn filters(b: &mut QueryBuilder<'_, Sqlite>, q: &TradeQuery, col_ts: &str) {
    b.push(" WHERE 1 = 1");
    if !q.accounts.is_empty() {
        b.push(" AND account_id IN (");
        let mut s = b.separated(", ");
        for a in &q.accounts {
            s.push_bind(*a);
        }
        b.push(")");
    }
    if let Some(f) = q.from_ms {
        b.push(format!(" AND {col_ts} >= ")).push_bind(f);
    }
    if let Some(t) = q.to_ms {
        b.push(format!(" AND {col_ts} < ")).push_bind(t);
    }
}

fn base_of(inst: &str) -> String {
    inst.split(['-', '_', '/'])
        .next()
        .unwrap_or(inst)
        .trim_end_matches("USDT")
        .trim_end_matches("USDC")
        .to_string()
}

/// The add counts of a stored trip (the app's `Trip.facts`, from its fills); None without fills.
fn adds_of(data: &str) -> Option<AddCounts> {
    #[derive(serde::Deserialize)]
    struct Stored {
        facts: Option<sealpilot_core::trips::FillFacts>,
    }
    let f = serde_json::from_str::<Stored>(data).ok()?.facts?;
    Some(AddCounts {
        adds: f.adds,
        adds_to_loser: f.adds_loser,
    })
}

#[async_trait]
impl TradeStore for AppTrades {
    async fn trips(&self, q: &TradeQuery) -> Result<Vec<TripRecord>> {
        let s = self.cell.get()?;
        let names = labels(&s.db).await?;
        let mut b = QueryBuilder::new("SELECT account_id, data FROM trips");
        filters(&mut b, q, "closed_ms");
        b.push(" ORDER BY closed_ms DESC");
        let cap = q.cap();
        // Instrument and direction live in the JSON: filter in memory, reading at most 4× the cap.
        let narrow = q.inst.is_none() && q.base.is_none() && q.dir.is_none();
        b.push(" LIMIT ")
            .push_bind(if narrow { cap as i64 } else { cap as i64 * 4 });
        let rows: Vec<(i64, String)> = b.build_query_as().fetch_all(&s.db).await?;
        let mut out = Vec::new();
        for (account, data) in rows {
            let Ok(trip) = serde_json::from_str::<Trip>(&data) else {
                continue;
            };
            let adds = adds_of(&data);
            if !q.matches(
                account,
                &trip.inst,
                &trip.base,
                Some(trip.dir),
                trip.closed_ms,
            ) {
                continue;
            }
            out.push(TripRecord {
                account,
                account_label: names.get(&account).cloned().unwrap_or_default(),
                trip,
                adds,
            });
            if out.len() >= cap {
                break;
            }
        }
        Ok(out)
    }

    /// The stored trip JSON (with the app's own fields such as `facts`), oldest open first, as
    /// `sync::load_all_trips` reads it. Instrument and direction filters apply in memory.
    async fn trips_json(&self, q: &TradeQuery) -> Result<Vec<(i64, serde_json::Value)>> {
        let s = self.cell.get()?;
        let mut b = QueryBuilder::new("SELECT account_id, data FROM trips");
        filters(&mut b, q, "closed_ms");
        b.push(" ORDER BY opened_ms");
        let rows: Vec<(i64, String)> = b.build_query_as().fetch_all(&s.db).await?;
        let mut out = Vec::new();
        for (account, data) in rows {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&data) else {
                continue;
            };
            let Ok(trip) = serde_json::from_value::<Trip>(v.clone()) else {
                continue;
            };
            if q.matches(
                account,
                &trip.inst,
                &trip.base,
                Some(trip.dir),
                trip.closed_ms,
            ) {
                out.push((account, v));
            }
        }
        // The newest `cap` (by open time), as the kernel's wrapper keeps them.
        let cap = q.cap();
        if out.len() > cap {
            out.drain(..out.len() - cap);
        }
        Ok(out)
    }

    async fn fills(&self, q: &FillQuery) -> Result<Vec<FillRecord>> {
        let s = self.cell.get()?;
        let names = labels(&s.db).await?;
        let mut b = QueryBuilder::new(
            "SELECT account_id, inst, trade_id, ts, side, pos_side, px, qty, fee, realized, maker, order_id FROM fills",
        );
        filters(&mut b, q, "ts");
        if let Some(i) = &q.inst {
            b.push(" AND inst = ").push_bind(i.clone());
        }
        b.push(" ORDER BY ts DESC LIMIT ")
            .push_bind(q.cap() as i64 * if q.base.is_some() { 4 } else { 1 });
        #[allow(clippy::type_complexity)]
        let rows: Vec<(
            i64,
            String,
            String,
            i64,
            String,
            String,
            f64,
            f64,
            f64,
            f64,
            i64,
            String,
        )> = b.build_query_as().fetch_all(&s.db).await?;
        Ok(rows
            .into_iter()
            .filter(|r| q.matches(r.0, &r.1, &base_of(&r.1), None, r.3))
            .take(q.cap())
            .map(|r| FillRecord {
                account: r.0,
                account_label: names.get(&r.0).cloned().unwrap_or_default(),
                inst: r.1,
                trade_id: r.2,
                ts: r.3,
                side: if r.4.eq_ignore_ascii_case("sell") {
                    Side::Sell
                } else {
                    Side::Buy
                },
                pos_side: r.5,
                px: r.6,
                qty: r.7,
                fee: r.8,
                realized: r.9,
                maker: r.10 != 0,
                order_id: r.11,
            })
            .collect())
    }

    async fn income(&self, q: &TradeQuery) -> Result<Vec<IncomeRecord>> {
        let s = self.cell.get()?;
        let mut b =
            QueryBuilder::new("SELECT account_id, ts, kind, inst, amount, tx_id FROM income");
        filters(&mut b, q, "ts");
        if let Some(i) = &q.inst {
            b.push(" AND inst = ").push_bind(i.clone());
        }
        b.push(" ORDER BY ts DESC LIMIT ")
            .push_bind(q.cap() as i64 * if q.base.is_some() { 4 } else { 1 });
        let rows: Vec<(i64, i64, String, String, f64, Option<String>)> =
            b.build_query_as().fetch_all(&s.db).await?;
        Ok(rows
            .into_iter()
            .filter(|r| q.matches(r.0, &r.3, &base_of(&r.3), None, r.1))
            .take(q.cap())
            .map(|r| IncomeRecord {
                account: r.0,
                ts: r.1,
                kind: r.2,
                inst: r.3,
                amount: r.4,
                tx_id: r.5.unwrap_or_default(),
            })
            .collect())
    }

    async fn live(&self, accounts: &[i64]) -> Result<Vec<LivePosition>> {
        let s = self.cell.get()?;
        let names = labels(&s.db).await?;
        let trips = s
            .monitor
            .view
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|v| v.trips.clone())
            .unwrap_or_default();
        Ok(trips
            .into_iter()
            .filter(|t| t.closed_ms.is_none())
            .filter(|t| accounts.is_empty() || accounts.contains(&t.account))
            .map(|t| LivePosition {
                account: t.account,
                account_label: names.get(&t.account).cloned().unwrap_or_default(),
                key: t.key.clone(),
                inst: t.inst.clone(),
                base: t.base.clone(),
                dir: dir(t.dir),
                qty: t.qty,
                avg_px: t.entry,
                upl: t.upl,
                notional: t.notional,
                leverage: None,
                opened_ms: Some(t.opened_ms),
            })
            .collect())
    }
}

pub fn dir(d: sealpilot_core::Dir) -> Dir {
    match d {
        sealpilot_core::Dir::Long => Dir::Long,
        sealpilot_core::Dir::Short => Dir::Short,
    }
}

/// `AccountStore` over `accounts` (never the sealed keys).
pub struct AppAccounts {
    pub db: SqlitePool,
}

#[async_trait]
impl AccountStore for AppAccounts {
    async fn accounts(&self) -> Result<Vec<AccountInfo>> {
        Ok(sqlx::query_as::<_, (i64, String, String, String)>(
            "SELECT id, exchange, COALESCE(account_kind, ''), label FROM accounts ORDER BY id",
        )
        .fetch_all(&self.db)
        .await?
        .into_iter()
        .map(|(id, exchange, kind, label)| AccountInfo {
            id,
            exchange,
            kind,
            label,
        })
        .collect())
    }
}

/// The owner's zone, from the rules (`tz_name`, else the fixed offset).
pub struct AppLocale {
    pub cell: StateCell,
}

#[async_trait]
impl Locale for AppLocale {
    async fn tz_offset_min(&self) -> i32 {
        match self.cell.get() {
            Ok(s) => crate::api::load_rules(&s)
                .await
                .map(|r| r.tz_offset_min)
                .unwrap_or(0),
            Err(_) => 0,
        }
    }

    /// The language the owner chose for alerts and the daily report (the Rules page's alert language).
    async fn lang(&self) -> String {
        match self.cell.get() {
            Ok(s) => crate::api::load_rules(&s)
                .await
                .map(|r| r.alert_lang)
                .unwrap_or_else(|_| "en".into()),
            Err(_) => "en".into(),
        }
    }

    async fn tz_name(&self) -> String {
        let Ok(s) = self.cell.get() else {
            return "UTC".into();
        };
        match crate::api::load_rules(&s).await {
            Ok(r) => r
                .tz_name
                .clone()
                .unwrap_or_else(|| offset_label(r.tz_offset_min)),
            Err(_) => "UTC".into(),
        }
    }

    async fn app_url(&self) -> Option<String> {
        crate::journal::app_url(&*self.cell.get().ok()?).await
    }
}

pub fn offset_label(min: i32) -> String {
    let sign = if min < 0 { '-' } else { '+' };
    let m = min.abs();
    format!("UTC{sign}{:02}:{:02}", m / 60, m % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_counts_come_from_the_trips_fills() {
        let with = r#"{"key":"k","facts":{"fills":4,"orders":4,"taker_share":0.5,"adds":3,"adds_loser":2}}"#;
        assert_eq!(
            adds_of(with),
            Some(AddCounts {
                adds: 3,
                adds_to_loser: 2
            })
        );
        assert_eq!(adds_of(r#"{"key":"k","facts":null}"#), None);
        assert_eq!(adds_of(r#"{"key":"k"}"#), None);
        assert_eq!(adds_of("not json"), None);
    }
}
