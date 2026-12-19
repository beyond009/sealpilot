//! The write path into the kernel's trade storage (`write:trades`).
//!
//! The kernel owns trips, fills and income (the trade data plane). One plugin fills them: the official
//! `sync.history`. `write:trades` is the narrowest grant that allows it:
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

/// Plugins that may hold `write:trades`.
pub const TRADE_WRITERS: &[&str] = &["sync.history"];

/// The outcome of a sync, kept on the account row.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SyncStatus {
    /// `None` after a sync that worked.
    pub error: Option<String>,
    /// When the sync finished; kept unchanged after a failed one.
    pub at_ms: i64,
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
}
