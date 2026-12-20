//! The write path into the kernel's trade storage (`write:trades`).
//!
//! The kernel owns trips, fills and income (the trade data plane). Two official plugins fill them: `sync.history`
//! (from the exchanges' APIs) and `import.csv` (from files the owner uploads). `write:trades` is the narrowest
//! grant that allows it:
//!
//! - only an official plugin whose id is listed in [`TRADE_WRITERS`] may hold it ([`crate::Manifest::check_trust`]
//!   refuses the manifest otherwise), so no marketplace or developer plugin can ever write trade history;
//! - it writes rows of known shapes (fills, income, trips, the account's sync status), never SQL;
//! - every call is audited.
//!
//! The app implements [`TradeWriter`] over its tables; plugins reach it through [`crate::Ctx::trade_writer`].

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ctx::Ctx;
use crate::error::{KernelError, Result};
use crate::exchange::{HistFill, HistIncome, HistoryCursor};
use crate::permissions::Permission;

/// Plugins that may hold `write:trades`: the history sync and the file import, both official.
pub const TRADE_WRITERS: &[&str] = &["sync.history", "import.csv"];

/// The account kind of an account made for imported history: no key, never synced, never key-checked, not
/// watched by the live monitor.
pub const MANUAL_KIND: &str = "manual";

/// The outcome of a sync, kept on the account row.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SyncStatus {
    /// `None` after a sync that worked.
    pub error: Option<String>,
    /// When the sync finished; kept unchanged after a failed one.
    pub at_ms: i64,
}

/// A Binance history file request (`history_jobs`). Binance allows only a few requests a month, so each is
/// recorded before waiting and resumed after a restart.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HistoryJob {
    /// Assigned by the store.
    pub id: i64,
    pub account: i64,
    /// `trade`, `income`, or `note` (a message about the download as a whole).
    pub kind: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub download_id: Option<String>,
    /// `waiting`, `done`, `failed`, `stopped`.
    pub status: String,
    pub rows: Option<i64>,
    pub message: Option<String>,
    pub requested_at: i64,
}

/// The app's trade storage, write side. Unfiltered; plugins go through [`TradeWrites`].
#[async_trait]
pub trait TradeWriter: Send + Sync + 'static {
    /// What is stored for the account, for an incremental download (`source` is the trips source).
    async fn cursor(&self, account: i64, source: &str) -> Result<HistoryCursor>;
    /// Stores fills, skipping ones already stored (same instrument and trade id). Returns the new ones.
    async fn insert_fills(&self, account: i64, fills: &[HistFill]) -> Result<Vec<HistFill>>;
    /// Stores income rows, skipping ones already stored. Returns how many were new.
    async fn insert_income(&self, account: i64, rows: &[HistIncome]) -> Result<usize>;
    /// Every stored fill of the account, oldest first.
    async fn fills(&self, account: i64) -> Result<Vec<HistFill>>;
    /// Every stored income row of the account.
    async fn income(&self, account: i64) -> Result<Vec<HistIncome>>;
    /// Stored trips of the account (of one source, or all), in the app's trip JSON (`sealpilot_core::Trip`:
    /// the fields of [`crate::events::Trip`] plus fill facts).
    async fn trips(&self, account: i64, source: Option<&str>) -> Result<Vec<Value>>;
    /// Writes trips (same JSON; `key`, `opened_ms`, `closed_ms` and `net` are required); `replace` first deletes the account's trips of this source (a full rebuild).
    async fn save_trips(
        &self,
        account: i64,
        source: &str,
        trips: &[Value],
        replace: bool,
    ) -> Result<()>;
    /// Moves the account's income cursor.
    async fn set_income_cursor(&self, account: i64, at_ms: i64) -> Result<()>;
    /// Records a sync's outcome on the account.
    async fn set_sync_status(&self, account: i64, status: &SyncStatus) -> Result<()>;
    /// The account's history file jobs, newest first (at most 50).
    async fn jobs(&self, account: i64) -> Result<Vec<HistoryJob>>;
    /// The newest job of this kind covering `start_ms..=end_ms` (within a day) that did not fail.
    async fn find_job(
        &self,
        account: i64,
        kind: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<Option<HistoryJob>>;
    /// Records a job; returns its id.
    async fn add_job(&self, job: &HistoryJob) -> Result<i64>;
    /// Marks a job done (or another status) with its row count.
    async fn set_job(&self, id: i64, status: &str, rows: Option<i64>) -> Result<()>;

    /// Creates an account for imported history ([`MANUAL_KIND`], no key). Returns its id. (Added for
    /// `import.csv`; the default refuses.)
    async fn add_manual_account(&self, _exchange: &str, _label: &str) -> Result<i64> {
        Err(KernelError::Unavailable("manual accounts".into()).into())
    }
    /// Stores imported fills and income, skipping rows already stored (same keys as [`TradeWriter::insert_fills`]
    /// and [`TradeWriter::insert_income`]), and marks the new rows with `import` so
    /// [`TradeWriter::delete_import`] can take exactly them out again. Returns the new fills and how many income
    /// rows were new.
    async fn insert_import(
        &self,
        _account: i64,
        _import: i64,
        _fills: &[HistFill],
        _income: &[HistIncome],
    ) -> Result<(Vec<HistFill>, usize)> {
        Err(KernelError::Unavailable("imports".into()).into())
    }
    /// Deletes the fills and income rows marked with `import` on this account. Returns how many of each.
    async fn delete_import(&self, _account: i64, _import: i64) -> Result<(u64, u64)> {
        Err(KernelError::Unavailable("imports".into()).into())
    }
}

/// A plugin's write access to trade storage. Every method needs `write:trades` and is audited.
#[derive(Clone)]
pub struct TradeWrites {
    ctx: Ctx,
}

impl TradeWrites {
    pub(crate) fn new(ctx: Ctx) -> TradeWrites {
        TradeWrites { ctx }
    }

    fn store(&self) -> Result<Arc<dyn TradeWriter>> {
        let p = Permission::Write {
            object: "trades".into(),
        };
        self.ctx.require(&p)?;
        if self.ctx.is_disposed() {
            return Err(KernelError::Disposed.into());
        }
        let w = self
            .ctx
            .kernel()?
            .trade_writer
            .clone()
            .ok_or_else(|| KernelError::Unavailable("no trade storage".into()))?;
        self.ctx.allow(&p.to_string());
        Ok(w)
    }

    pub async fn cursor(&self, account: i64, source: &str) -> Result<HistoryCursor> {
        self.store()?.cursor(account, source).await
    }
    pub async fn insert_fills(&self, account: i64, fills: &[HistFill]) -> Result<Vec<HistFill>> {
        self.store()?.insert_fills(account, fills).await
    }
    pub async fn insert_income(&self, account: i64, rows: &[HistIncome]) -> Result<usize> {
        self.store()?.insert_income(account, rows).await
    }
    pub async fn fills(&self, account: i64) -> Result<Vec<HistFill>> {
        self.store()?.fills(account).await
    }
    pub async fn income(&self, account: i64) -> Result<Vec<HistIncome>> {
        self.store()?.income(account).await
    }
    pub async fn trips(&self, account: i64, source: Option<&str>) -> Result<Vec<Value>> {
        self.store()?.trips(account, source).await
    }
    pub async fn save_trips(
        &self,
        account: i64,
        source: &str,
        trips: &[Value],
        replace: bool,
    ) -> Result<()> {
        self.store()?
            .save_trips(account, source, trips, replace)
            .await
    }
    pub async fn set_income_cursor(&self, account: i64, at_ms: i64) -> Result<()> {
        self.store()?.set_income_cursor(account, at_ms).await
    }
    pub async fn set_sync_status(&self, account: i64, status: &SyncStatus) -> Result<()> {
        self.store()?.set_sync_status(account, status).await
    }
    pub async fn jobs(&self, account: i64) -> Result<Vec<HistoryJob>> {
        self.store()?.jobs(account).await
    }
    pub async fn find_job(
        &self,
        account: i64,
        kind: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<Option<HistoryJob>> {
        self.store()?
            .find_job(account, kind, start_ms, end_ms)
            .await
    }
    pub async fn add_job(&self, job: &HistoryJob) -> Result<i64> {
        self.store()?.add_job(job).await
    }
    pub async fn set_job(&self, id: i64, status: &str, rows: Option<i64>) -> Result<()> {
        self.store()?.set_job(id, status, rows).await
    }
    pub async fn add_manual_account(&self, exchange: &str, label: &str) -> Result<i64> {
        self.store()?.add_manual_account(exchange, label).await
    }
    pub async fn insert_import(
        &self,
        account: i64,
        import: i64,
        fills: &[HistFill],
        income: &[HistIncome],
    ) -> Result<(Vec<HistFill>, usize)> {
        self.store()?
            .insert_import(account, import, fills, income)
            .await
    }
    pub async fn delete_import(&self, account: i64, import: i64) -> Result<(u64, u64)> {
        self.store()?.delete_import(account, import).await
    }
}
