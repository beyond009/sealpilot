//! Audit: `kernel_audit(ts, plugin, permission, ok)`, written off the hot path by one background task.
//!
//! Denials are always recorded. Allowed uses are recorded for the risky facilities (egress, vault, LLM,
//! notifications, routes). Entries never carry payloads.

use serde::Serialize;
use sqlx::SqlitePool;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

use crate::ctx::Ctx;
use crate::error::Result;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditEntry {
    /// Unix ms.
    pub ts: i64,
    pub plugin: String,
    pub permission: String,
    pub ok: bool,
}

enum Msg {
    Entry(AuditEntry),
    Flush(oneshot::Sender<()>),
}

#[derive(Clone)]
pub(crate) struct AuditSink {
    tx: mpsc::UnboundedSender<Msg>,
}

impl AuditSink {
    pub(crate) fn start(pool: SqlitePool) -> (AuditSink, AbortHandle) {
        let (tx, mut rx) = mpsc::unbounded_channel::<Msg>();
        let task = tokio::spawn(async move {
            while let Some(first) = rx.recv().await {
                let mut batch = vec![first];
                while batch.len() < 256 {
                    match rx.try_recv() {
                        Ok(m) => batch.push(m),
                        Err(_) => break,
                    }
                }
                let mut entries = Vec::new();
                let mut flushes = Vec::new();
                for m in batch {
                    match m {
                        Msg::Entry(e) => entries.push(e),
                        Msg::Flush(f) => flushes.push(f),
                    }
                }
                if !entries.is_empty() {
                    if let Err(e) = write(&pool, &entries).await {
                        if pool.is_closed() {
                            // The server is stopping: recorded after the last flush, by tasks still winding down.
                            tracing::info!(
                                lost = entries.len(),
                                "audit entries after shutdown not written"
                            );
                        } else {
                            tracing::error!(error = %e, lost = entries.len(), "audit write failed");
                        }
                    }
                }
                for f in flushes {
                    let _ = f.send(());
                }
            }
        });
        (AuditSink { tx }, task.abort_handle())
    }

    pub(crate) fn record(&self, plugin: &str, permission: &str, ok: bool) {
        let e = AuditEntry {
            ts: chrono::Utc::now().timestamp_millis(),
            plugin: plugin.to_string(),
            permission: permission.chars().take(160).collect(),
            ok,
        };
        let _ = self.tx.send(Msg::Entry(e));
    }

    /// Waits until everything recorded so far is written.
    pub(crate) async fn flush(&self) {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(Msg::Flush(tx)).is_ok() {
            let _ = rx.await;
        }
    }
}

async fn write(pool: &SqlitePool, entries: &[AuditEntry]) -> Result<()> {
    let mut tx = pool.begin().await?;
    for e in entries {
        sqlx::query("INSERT INTO kernel_audit (ts, plugin, permission, ok) VALUES (?, ?, ?, ?)")
            .bind(e.ts)
            .bind(&e.plugin)
            .bind(&e.permission)
            .bind(e.ok)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn query(
    pool: &SqlitePool,
    plugin: Option<&str>,
    limit: i64,
) -> Result<Vec<AuditEntry>> {
    let rows: Vec<(i64, String, String, bool)> = sqlx::query_as(
        "SELECT ts, plugin, permission, ok FROM kernel_audit WHERE (?1 IS NULL OR plugin = ?1) \
         ORDER BY rowid DESC LIMIT ?2",
    )
    .bind(plugin)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(ts, plugin, permission, ok)| AuditEntry {
            ts,
            plugin,
            permission,
            ok,
        })
        .collect())
}

pub(crate) async fn query_since(
    pool: &SqlitePool,
    plugin: Option<&str>,
    since: i64,
    limit: i64,
) -> Result<Vec<AuditEntry>> {
    let rows: Vec<(i64, String, String, bool)> = sqlx::query_as(
        "SELECT ts, plugin, permission, ok FROM kernel_audit WHERE (?1 IS NULL OR plugin = ?1) AND ts >= ?2 \
         ORDER BY rowid DESC LIMIT ?3",
    )
    .bind(plugin)
    .bind(since)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(ts, plugin, permission, ok)| AuditEntry {
            ts,
            plugin,
            permission,
            ok,
        })
        .collect())
}

/// A plugin's view of the audit trail.
#[derive(Clone)]
pub struct Audit {
    ctx: Ctx,
}

impl Audit {
    pub(crate) fn new(ctx: Ctx) -> Audit {
        Audit { ctx }
    }

    /// Records a plugin-defined action. It is stored as `self:<action>`, so it cannot pass for a kernel check.
    pub fn record(&self, action: &str, ok: bool) {
        if let Ok(k) = self.ctx.kernel() {
            k.audit.record(self.ctx.id(), &format!("self:{action}"), ok);
        }
    }

    /// The plugin's own recent entries, newest first.
    pub async fn recent(&self, limit: i64) -> Result<Vec<AuditEntry>> {
        let k = self.ctx.kernel()?;
        k.audit.flush().await;
        query(&k.pool, Some(self.ctx.id()), limit).await
    }
}
