//! The kernel's `TradeWriter` over the app's `fills`, `income`, `trips`, `history_jobs` and the accounts' sync
//! columns. Only `sync.history` and `import.csv` (`write:trades`) reach it.

use async_trait::async_trait;
use sealpilot_kernel::events::Side;
use sealpilot_kernel::exchange::{HistFill, HistIncome, HistoryCursor, IncomeKind, PosSide};
use sealpilot_kernel::{HistoryJob, Result, SyncStatus, TradeWriter};
use serde_json::Value;
use sqlx::SqlitePool;

pub struct AppTradeWriter {
    pub db: SqlitePool,
    /// Refreshed when an import adds an account, so its label is masked like every other.
    pub labels: std::sync::Arc<super::AppLabels>,
}

/// Longest label of an account made for imported history.
const MAX_LABEL_CHARS: usize = 60;

fn side(s: &str) -> Side {
    if s == "sell" {
        Side::Sell
    } else {
        Side::Buy
    }
}

fn pos_side(s: &str) -> PosSide {
    match s {
        "long" => PosSide::Long,
        "short" => PosSide::Short,
        _ => PosSide::Both,
    }
}

fn kind_text(k: IncomeKind) -> &'static str {
    match k {
        IncomeKind::Funding => "funding",
        IncomeKind::LiquidationFee => "liquidation_fee",
        IncomeKind::Other => "other",
    }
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

type JobRow = (
    i64,
    i64,
    String,
    i64,
    i64,
    Option<String>,
    String,
    Option<i64>,
    Option<String>,
    i64,
);

fn job(
    (id, account, kind, start_ms, end_ms, download_id, status, rows, message, requested_at): JobRow,
) -> HistoryJob {
    HistoryJob {
        id,
        account,
        kind,
        start_ms,
        end_ms,
        download_id,
        status,
        rows,
        message,
        requested_at,
    }
}

const JOB_COLS: &str =
    "id, account_id, kind, start_ms, end_ms, download_id, status, rows, message, requested_at";

type Tx<'a> = sqlx::Transaction<'a, sqlx::Sqlite>;

/// Inserts fills that are not stored yet (same instrument and trade id), marking them with `import` if given.
async fn put_fills(
    tx: &mut Tx<'_>,
    account: i64,
    import: Option<i64>,
    fills: &[HistFill],
) -> Result<Vec<HistFill>> {
    let mut new = Vec::new();
    for f in fills {
        if f.trade_id.is_empty() || f.inst.is_empty() {
            continue;
        }
        let n = sqlx::query(
            "INSERT OR IGNORE INTO fills (account_id, inst, trade_id, ts, side, pos_side, px, qty, fee, realized, maker, order_id, import_id)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(account)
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
        .bind(import)
        .execute(&mut **tx)
        .await?
        .rows_affected();
        if n > 0 {
            new.push(f.clone());
        }
    }
    Ok(new)
}

/// Inserts income rows that are not stored yet, marking them with `import` if given.
async fn put_income(
    tx: &mut Tx<'_>,
    account: i64,
    import: Option<i64>,
    rows: &[HistIncome],
) -> Result<usize> {
    let mut n = 0;
    for i in rows {
        n += sqlx::query("INSERT OR IGNORE INTO income (account_id, ts, ts_sec, kind, inst, amount, tx_id, import_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(account)
            .bind(i.ts)
            .bind(i.ts.div_euclid(1000))
            .bind(kind_text(i.kind))
            .bind(&i.inst)
            .bind(i.amount)
            .bind(&i.tx_id)
            .bind(import)
            .execute(&mut **tx)
            .await?
            .rows_affected() as usize;
    }
    Ok(n)
}

#[async_trait]
impl TradeWriter for AppTradeWriter {
    async fn cursor(&self, account: i64, source: &str) -> Result<HistoryCursor> {
        let db = &self.db;
        let last_closed_ms: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(closed_ms) FROM trips WHERE account_id = ? AND source = ?",
        )
        .bind(account)
        .bind(source)
        .fetch_one(db)
        .await?;
        let last_fill_ms: Option<i64> =
            sqlx::query_scalar("SELECT MAX(ts) FROM fills WHERE account_id = ?")
                .bind(account)
                .fetch_one(db)
                .await?;
        let by_inst: Vec<(String, i64)> =
            sqlx::query_as("SELECT inst, MAX(ts) FROM fills WHERE account_id = ? GROUP BY inst")
                .bind(account)
                .fetch_all(db)
                .await?;
        let last_funding_ms: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(ts) FROM income WHERE account_id = ? AND kind = 'funding'",
        )
        .bind(account)
        .fetch_one(db)
        .await?;
        let income_cursor: Option<i64> =
            sqlx::query_scalar("SELECT income_cursor FROM accounts WHERE id = ?")
                .bind(account)
                .fetch_optional(db)
                .await?
                .flatten();
        Ok(HistoryCursor {
            now_ms: crate::now_ms(),
            last_closed_ms,
            last_fill_ms,
            last_fill_by_inst: by_inst.into_iter().collect(),
            last_funding_ms,
            income_cursor,
        })
    }

    async fn insert_fills(&self, account: i64, fills: &[HistFill]) -> Result<Vec<HistFill>> {
        let mut tx = self.db.begin().await?;
        let new = put_fills(&mut tx, account, None, fills).await?;
        tx.commit().await?;
        Ok(new)
    }

    async fn insert_income(&self, account: i64, rows: &[HistIncome]) -> Result<usize> {
        let mut tx = self.db.begin().await?;
        let n = put_income(&mut tx, account, None, rows).await?;
        tx.commit().await?;
        Ok(n)
    }

    async fn add_manual_account(&self, exchange: &str, label: &str) -> Result<i64> {
        let label: String = label.trim().chars().take(MAX_LABEL_CHARS).collect();
        anyhow::ensure!(!label.is_empty(), "the account needs a name");
        let exchange: String = exchange
            .trim()
            .to_ascii_lowercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(20)
            .collect();
        let exchange = if exchange.is_empty() {
            "other".to_string()
        } else {
            exchange
        };
        let id = sqlx::query("INSERT INTO accounts (exchange, label, account_kind, secret, created_at) VALUES (?, ?, ?, '', ?)")
            .bind(&exchange)
            .bind(&label)
            .bind(sealpilot_kernel::MANUAL_KIND)
            .bind(crate::now_ms())
            .execute(&self.db)
            .await?
            .last_insert_rowid();
        self.labels.refresh(&self.db).await;
        Ok(id)
    }

    async fn insert_import(
        &self,
        account: i64,
        import: i64,
        fills: &[HistFill],
        income: &[HistIncome],
    ) -> Result<(Vec<HistFill>, usize)> {
        let mut tx = self.db.begin().await?;
        let new = put_fills(&mut tx, account, Some(import), fills).await?;
        let n = put_income(&mut tx, account, Some(import), income).await?;
        tx.commit().await?;
        Ok((new, n))
    }

    async fn delete_import(&self, account: i64, import: i64) -> Result<(u64, u64)> {
        let mut tx = self.db.begin().await?;
        let f = sqlx::query("DELETE FROM fills WHERE account_id = ? AND import_id = ?")
            .bind(account)
            .bind(import)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let i = sqlx::query("DELETE FROM income WHERE account_id = ? AND import_id = ?")
            .bind(account)
            .bind(import)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok((f, i))
    }

    async fn fills(&self, account: i64) -> Result<Vec<HistFill>> {
        let rows: Vec<FillRow> = sqlx::query_as(
            "SELECT inst, trade_id, ts, side, pos_side, px, qty, fee, realized, maker, order_id FROM fills WHERE account_id = ? ORDER BY ts",
        )
        .bind(account)
        .fetch_all(&self.db)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(inst, trade_id, ts, s, ps, px, qty, fee, realized, maker, order_id)| HistFill {
                    inst,
                    ts,
                    side: side(&s),
                    pos_side: pos_side(&ps),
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

    async fn income(&self, account: i64) -> Result<Vec<HistIncome>> {
        let rows: Vec<(i64, String, String, f64, Option<String>)> =
            sqlx::query_as("SELECT ts, kind, inst, amount, tx_id FROM income WHERE account_id = ?")
                .bind(account)
                .fetch_all(&self.db)
                .await?;
        Ok(rows
            .into_iter()
            .map(|(ts, kind, inst, amount, tx_id)| HistIncome {
                ts,
                kind: match kind.as_str() {
                    "funding" => IncomeKind::Funding,
                    "liquidation_fee" => IncomeKind::LiquidationFee,
                    _ => IncomeKind::Other,
                },
                inst,
                amount,
                tx_id: tx_id.unwrap_or_default(),
            })
            .collect())
    }

    async fn trips(&self, account: i64, source: Option<&str>) -> Result<Vec<Value>> {
        let rows: Vec<String> = match source {
            Some(s) => {
                sqlx::query_scalar("SELECT data FROM trips WHERE account_id = ? AND source = ?")
                    .bind(account)
                    .bind(s)
                    .fetch_all(&self.db)
                    .await?
            }
            None => {
                sqlx::query_scalar("SELECT data FROM trips WHERE account_id = ?")
                    .bind(account)
                    .fetch_all(&self.db)
                    .await?
            }
        };
        rows.iter().map(|d| Ok(serde_json::from_str(d)?)).collect()
    }

    async fn save_trips(
        &self,
        account: i64,
        source: &str,
        trips: &[Value],
        replace: bool,
    ) -> Result<()> {
        let mut tx = self.db.begin().await?;
        if replace {
            sqlx::query("DELETE FROM trips WHERE account_id = ? AND source = ?")
                .bind(account)
                .bind(source)
                .execute(&mut *tx)
                .await?;
        }
        for t in trips {
            let key = t.get("key").and_then(Value::as_str).unwrap_or_default();
            let int = |k: &str| t.get(k).and_then(Value::as_i64).unwrap_or_default();
            anyhow::ensure!(!key.is_empty(), "a trip without a key");
            sqlx::query(
                "INSERT INTO trips (account_id, key, source, opened_ms, closed_ms, net, data) VALUES (?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT (account_id, key) DO UPDATE SET opened_ms = excluded.opened_ms, closed_ms = excluded.closed_ms,
                 net = excluded.net, data = excluded.data",
            )
            .bind(account)
            .bind(key)
            .bind(source)
            .bind(int("opened_ms"))
            .bind(int("closed_ms"))
            .bind(t.get("net").and_then(Value::as_f64).unwrap_or_default())
            .bind(serde_json::to_string(t)?)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn set_income_cursor(&self, account: i64, at_ms: i64) -> Result<()> {
        sqlx::query("UPDATE accounts SET income_cursor = ? WHERE id = ?")
            .bind(at_ms)
            .bind(account)
            .execute(&self.db)
            .await?;
        Ok(())
    }

    async fn set_sync_status(&self, account: i64, s: &SyncStatus) -> Result<()> {
        sqlx::query("UPDATE accounts SET sync_error = ?, last_sync_at = CASE WHEN ? IS NULL THEN ? ELSE last_sync_at END WHERE id = ?")
            .bind(&s.error)
            .bind(&s.error)
            .bind(s.at_ms)
            .bind(account)
            .execute(&self.db)
            .await?;
        Ok(())
    }

    async fn jobs(&self, account: i64) -> Result<Vec<HistoryJob>> {
        let rows: Vec<JobRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {JOB_COLS} FROM history_jobs WHERE account_id = ? ORDER BY id DESC LIMIT 50"
        )))
        .bind(account)
        .fetch_all(&self.db)
        .await?;
        Ok(rows.into_iter().map(job).collect())
    }

    async fn find_job(
        &self,
        account: i64,
        kind: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<Option<HistoryJob>> {
        const DAY: i64 = 86_400_000;
        let row: Option<JobRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {JOB_COLS} FROM history_jobs WHERE account_id = ? AND kind = ? AND end_ms >= ? AND start_ms <= ? AND status != 'failed' ORDER BY id DESC LIMIT 1"
        )))
        .bind(account)
        .bind(kind)
        .bind(end_ms - DAY)
        .bind(start_ms + DAY)
        .fetch_optional(&self.db)
        .await?;
        Ok(row.map(job))
    }

    async fn add_job(&self, j: &HistoryJob) -> Result<i64> {
        Ok(sqlx::query("INSERT INTO history_jobs (account_id, kind, start_ms, end_ms, download_id, status, rows, message, requested_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(j.account)
            .bind(&j.kind)
            .bind(j.start_ms)
            .bind(j.end_ms)
            .bind(&j.download_id)
            .bind(&j.status)
            .bind(j.rows)
            .bind(&j.message)
            .bind(j.requested_at)
            .execute(&self.db)
            .await?
            .last_insert_rowid())
    }

    async fn set_job(&self, id: i64, status: &str, rows: Option<i64>) -> Result<()> {
        sqlx::query("UPDATE history_jobs SET status = ?, rows = ? WHERE id = ?")
            .bind(status)
            .bind(rows)
            .bind(id)
            .execute(&self.db)
            .await?;
        Ok(())
    }
}
