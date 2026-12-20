//! `sync.history`: trade history from the exchanges into the trade store (moved from the app's `sync.rs`).
//!
//! - Every hour (and at start), each account with futures history is synced: the account's exchange adapter
//!   (`exchange.*`) downloads what is new since the store's cursor; new fills and income are stored, trips the
//!   exchange reports (OKX, Gate) are merged with fill facts, fill-based accounts are rebuilt from every stored
//!   fill and income row.
//! - New fills of an incremental sync are emitted as `fill@1`, with their real fees.
//! - Binance futures accounts can download their full history as yearly files (requests are recorded through
//!   the store, so a restart resumes them instead of asking Binance again).
//! - Writes go through `ctx.trade_writer()` (`write:trades`, which only this plugin may hold).
//!
//! The app reaches it through the [`HistorySync`] service.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use sealpilot_kernel::events::Fill as FillEvent;
use sealpilot_kernel::exchange::{
    ExchangeAccount, ExchangeAdapter, HistFill, HistoryBatch, HistorySync,
};
use sealpilot_kernel::{BoxFuture, Ctx, HistoryJob, Manifest, Plugin, Result, SyncStatus};
use serde_json::Value;

pub use sealpilot_kernel as kernel;

const DAY: i64 = 86_400_000;
const YEAR: i64 = 365 * DAY;
/// Binance USDⓈ-M futures launched in September 2019.
const BINANCE_FUTURES_START: i64 = 1_567_296_000_000;
/// Account kinds that have history (Coinbase: futures and USD spot fills; tastytrade: stock trades). The live
/// monitor watches the same kinds, and the accounts API marks the other accounts (`no_sync`) for the app.
pub const SYNCED_KINDS: &[&str] = &[
    "okx",
    "binance_pm",
    "binance_um",
    "bybit",
    "gate",
    "hyperliquid",
    "coinbase",
    "kraken",
    "bitget",
    "bitget_uta",
    "deribit",
    "tastytrade",
    "tastytrade_sandbox",
];

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn convert<A: serde::Serialize, B: serde::de::DeserializeOwned>(a: &A) -> Result<B> {
    Ok(serde_json::from_value(serde_json::to_value(a)?)?)
}

/// The trips source of an account kind: OKX and Gate report closed positions themselves, every other kind
/// (including accounts made for imported history) is rebuilt from its fills.
pub fn source_of(kind: &str) -> &'static str {
    match kind {
        "okx" => "okx",
        "gate" => "gate",
        // Classic Bitget accounts report closed positions with fees and funding; unified ones are fill-based.
        "bitget" => "bitget",
        _ => "fills",
    }
}

/// The service and its state.
pub struct Syncer {
    ctx: Ctx,
    /// One lock per account: a sync holds it while it runs.
    locks: Mutex<HashMap<i64, Arc<tokio::sync::Mutex<()>>>>,
    history_running: Mutex<HashSet<i64>>,
}

impl Syncer {
    fn lock_of(&self, account: i64) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.locks).entry(account).or_default().clone()
    }

    async fn account(&self, id: i64) -> Result<ExchangeAccount> {
        let a = self
            .ctx
            .accounts()
            .list()
            .await?
            .into_iter()
            .find(|a| a.id == id)
            .ok_or_else(|| anyhow::anyhow!("no such account"))?;
        Ok(ExchangeAccount {
            id: a.id,
            exchange: a.exchange,
            kind: a.kind,
        })
    }

    fn adapter(&self, a: &ExchangeAccount) -> Result<Arc<dyn ExchangeAdapter>> {
        self.ctx
            .get_named::<dyn ExchangeAdapter>(&a.exchange)
            .ok_or_else(|| anyhow::anyhow!("the exchange.{} plugin is off", a.exchange))
    }

    /// One sync of one account (the caller holds the account's lock).
    async fn sync_account(&self, id: i64) -> Result<()> {
        let a = self.account(id).await?;
        if !SYNCED_KINDS.contains(&a.kind.as_str()) {
            anyhow::bail!("this account has no trade history to sync ({})", a.kind);
        }
        let ad = self.adapter(&a)?;
        let w = self.ctx.trade_writer();
        let source = source_of(&a.kind);
        let mut cursor = w.cursor(id, source).await?;
        if cursor.now_ms == 0 {
            cursor.now_ms = self.ctx.now_ms();
        }
        let batch = ad.history(&a, &cursor).await?;
        let new = w.insert_fills(id, &batch.fills).await?;
        w.insert_income(id, &batch.income).await?;
        self.store_trips(id, source, &batch).await?;
        if let Some(c) = batch.income_cursor {
            w.set_income_cursor(id, c).await?;
        }
        for f in new {
            let _ = self.ctx.emit(fill_event(id, &f)).await;
        }
        Ok(())
    }

    async fn store_trips(&self, id: i64, source: &str, batch: &HistoryBatch) -> Result<()> {
        store_trips(&self.ctx, id, source, batch).await
    }

    async fn sync_and_record(&self, id: i64) -> Result<()> {
        let r = self.sync_account(id).await;
        let error = r.as_ref().err().map(|e| format!("{e:#}"));
        if let Some(e) = &error {
            tracing::warn!("sync of account {id} failed: {e}");
        }
        self.ctx
            .trade_writer()
            .set_sync_status(
                id,
                &SyncStatus {
                    error,
                    at_ms: self.ctx.now_ms(),
                },
            )
            .await?;
        r
    }

    async fn rebuild(&self, id: i64) -> Result<()> {
        self.store_trips(id, "fills", &HistoryBatch::default())
            .await
    }

    // ------------------------------------------------------------------------------- full history (Binance)

    async fn full_history(&self, id: i64) -> Result<()> {
        let a = self.account(id).await?;
        if !matches!(a.kind.as_str(), "binance_pm" | "binance_um") {
            anyhow::bail!("only Binance futures accounts have history downloads");
        }
        let ad = self.adapter(&a)?;
        let mut end = self.ctx.now_ms();
        loop {
            let start = (end - YEAR + 1).max(BINANCE_FUTURES_START);
            if end <= BINANCE_FUTURES_START {
                return Ok(());
            }
            let trade_rows = self.job(&*ad, &a, "trade", start, end).await?;
            self.job(&*ad, &a, "income", start, end).await?;
            self.rebuild(id).await?;
            if trade_rows == 0 {
                return Ok(());
            }
            end = start - 1;
        }
    }

    /// One download: reuse a recorded request for this period if there is one, else ask once.
    async fn job(
        &self,
        ad: &dyn ExchangeAdapter,
        a: &ExchangeAccount,
        kind: &str,
        start: i64,
        end: i64,
    ) -> Result<usize> {
        let w = self.ctx.trade_writer();
        let (job_id, download_id) = match w.find_job(a.id, kind, start, end).await? {
            Some(j) if j.status == "done" => return Ok(j.rows.unwrap_or(0) as usize),
            Some(HistoryJob {
                id,
                download_id: Some(did),
                ..
            }) => (id, did),
            _ => {
                let mut job = HistoryJob {
                    account: a.id,
                    kind: kind.into(),
                    start_ms: start,
                    end_ms: end,
                    requested_at: self.ctx.now_ms(),
                    ..Default::default()
                };
                match ad.history_file_request(a, kind, start, end).await {
                    Ok(did) => {
                        job.download_id = Some(did.clone());
                        job.status = "waiting".into();
                        (w.add_job(&job).await?, did)
                    }
                    Err(e) => {
                        job.status = "failed".into();
                        job.message = Some(format!("{e:#}"));
                        w.add_job(&job).await?;
                        anyhow::bail!(
                            "Binance refused the download request ({e:#}); it allows only a few per month"
                        );
                    }
                }
            }
        };
        // Binance prepares the file within minutes; give it up to an hour.
        for _ in 0..60 {
            tokio::time::sleep(Duration::from_secs(60)).await;
            if let Some(batch) = ad.history_file(a, kind, &download_id).await? {
                let rows = if kind == "trade" {
                    batch.fills.len()
                } else {
                    batch.income.len()
                };
                w.insert_fills(a.id, &batch.fills).await?;
                w.insert_income(a.id, &batch.income).await?;
                w.set_job(job_id, "done", Some(rows as i64)).await?;
                return Ok(rows);
            }
        }
        anyhow::bail!("Binance did not prepare the file within an hour; it is still recorded and will be picked up next time")
    }
}

/// Merges exchange-reported trips (with fill facts), or rebuilds a fill-based account from every stored fill and
/// income row. Shared with `import.csv`, so imported history is rebuilt the same way a sync rebuilds it. The
/// caller's `ctx` needs `write:trades`.
pub async fn store_trips(ctx: &Ctx, id: i64, source: &str, batch: &HistoryBatch) -> Result<()> {
    let w = ctx.trade_writer();
    let fills: Vec<sealpilot_core::Fill> = w
        .fills(id)
        .await?
        .iter()
        .map(convert)
        .collect::<Result<_>>()?;
    if source == "fills" {
        let income: Vec<sealpilot_core::Income> = w
            .income(id)
            .await?
            .iter()
            .map(|i| {
                Ok(sealpilot_core::Income {
                    ts: i.ts,
                    kind: convert(&i.kind)?,
                    inst: i.inst.clone(),
                    amount: i.amount,
                })
            })
            .collect::<Result<_>>()?;
        let trips = sealpilot_core::build_trips(&fills, &income);
        let trips: Vec<Value> = trips
            .iter()
            .map(serde_json::to_value)
            .collect::<std::result::Result<_, _>>()?;
        return w.save_trips(id, "fills", &trips, true).await;
    }
    let mut all: Vec<sealpilot_core::Trip> = w
        .trips(id, None)
        .await?
        .into_iter()
        .map(serde_json::from_value)
        .collect::<std::result::Result<_, _>>()?;
    for t in &batch.trips {
        let t: sealpilot_core::Trip = serde_json::from_value(t.clone())?;
        match all.iter_mut().find(|x| x.key == t.key) {
            Some(x) => *x = t,
            None => all.push(t),
        }
    }
    let with_facts = sealpilot_core::trips::attach_facts(all, &fills);
    let trips: Vec<Value> = with_facts
        .iter()
        .map(serde_json::to_value)
        .collect::<std::result::Result<_, _>>()?;
    w.save_trips(id, source, &trips, false).await
}

fn fill_event(account: i64, f: &HistFill) -> FillEvent {
    FillEvent {
        account,
        inst: f.inst.clone(),
        side: f.side,
        px: f.px,
        qty: f.qty,
        fee: f.fee,
        ts: f.ts,
        trade_id: f.trade_id.clone(),
    }
}

/// The service, shared with the background tasks.
struct Service(Arc<Syncer>);

#[async_trait]
impl HistorySync for Service {
    async fn sync_now(&self, account: i64) -> Result<()> {
        let l = self.0.lock_of(account);
        let _g = l.lock().await;
        self.0.sync_and_record(account).await
    }

    fn spawn_sync(&self, account: i64) -> bool {
        let l = self.0.lock_of(account);
        let Ok(g) = l.try_lock_owned() else {
            return false;
        };
        let s = self.0.clone();
        self.0.ctx.spawn(async move {
            let _g = g;
            let _ = s.sync_and_record(account).await;
        });
        true
    }

    fn running(&self, account: i64) -> (bool, bool) {
        let syncing = self.0.lock_of(account).try_lock().is_err();
        (syncing, lock(&self.0.history_running).contains(&account))
    }

    fn spawn_full_history(&self, account: i64) -> Result<bool> {
        if !lock(&self.0.history_running).insert(account) {
            return Ok(false);
        }
        let s = self.0.clone();
        self.0.ctx.spawn(async move {
            if let Err(e) = s.full_history(account).await {
                tracing::warn!("history download for account {account} stopped: {e:#}");
                let _ = s
                    .ctx
                    .trade_writer()
                    .add_job(&HistoryJob {
                        account,
                        kind: "note".into(),
                        status: "stopped".into(),
                        message: Some(format!("{e:#}")),
                        requested_at: s.ctx.now_ms(),
                        ..Default::default()
                    })
                    .await;
            }
            lock(&s.history_running).remove(&account);
        });
        Ok(true)
    }

    async fn jobs(&self, account: i64) -> Result<Vec<HistoryJob>> {
        self.0.ctx.trade_writer().jobs(account).await
    }

    async fn import(&self, account: i64, batch: HistoryBatch) -> Result<(usize, usize)> {
        let a = self.0.account(account).await?;
        if !matches!(a.kind.as_str(), "binance_pm" | "binance_um") {
            anyhow::bail!("history files are supported for Binance futures accounts only");
        }
        let w = self.0.ctx.trade_writer();
        let nf = w.insert_fills(account, &batch.fills).await?.len();
        let ni = w.insert_income(account, &batch.income).await?;
        self.0.rebuild(account).await?;
        Ok((nf, ni))
    }
}

pub struct SyncPlugin;

impl Plugin for SyncPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let s = Arc::new(Syncer {
                ctx: ctx.clone(),
                locks: Mutex::new(HashMap::new()),
                history_running: Mutex::new(HashSet::new()),
            });
            let svc: Arc<dyn HistorySync> = Arc::new(Service(s.clone()));
            ctx.provide::<dyn HistorySync>("default", svc.clone())?;
            // Hourly background sync of every account, starting now.
            let c = ctx.clone();
            ctx.spawn(async move {
                // Let the exchange adapters start first.
                tokio::time::sleep(Duration::from_secs(5)).await;
                loop {
                    let ids: Vec<i64> = match c.accounts().list().await {
                        Ok(l) => l
                            .into_iter()
                            .filter(|a| SYNCED_KINDS.contains(&a.kind.as_str()))
                            .map(|a| a.id)
                            .collect(),
                        Err(e) => {
                            tracing::warn!("sync: cannot list accounts: {e:#}");
                            Vec::new()
                        }
                    };
                    for id in ids {
                        svc.spawn_sync(id);
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                }
            });
            Ok(())
        })
    }
}

/// The plugin, for an explicit plugin list (`KernelConfig::plugins`).
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(SyncPlugin)
}

sealpilot_kernel::builtin!(plugin);

#[cfg(test)]
mod tests;
