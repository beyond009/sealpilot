//! Where the app's own notifications go: rule alerts, daily and weekly reports, order pushes and the history
//! notice. One function, [`deliver`], hands them to the kernel, which fans out to every live `notify` service:
//! one per enabled channel row (`notify.<kind>:<id>`) and one per subscribed browser (`notify.webpush:<id>`).
//! Plugins' own `ctx.notify()` (AI advice, precedent, weekly, revocation notices) reaches the same services.

use crate::AppState;
use sealpilot_kernel::{AdoptedChanged, Notification, NotifyLevel, NotifyReport};

/// The browser push plugin.
pub const WEBPUSH: &str = "notify.webpush";

/// The push plugin's record of devices whose browser unsubscribed (HTTP 404/410).
const GONE_TABLE: &str = "p_notify_webpush__gone";

/// Send one message to every enabled channel and subscribed device. Returns how many accepted it.
pub async fn deliver(state: &AppState, title: &str, text: &str) -> usize {
    deliver_report(state, title, text)
        .await
        .map(|r| r.delivered.len())
        .unwrap_or(0) // no channel enabled
}

/// [`deliver`], with what each channel said (service names `notify.<kind>:<id>`). `None`: no channel is on.
pub async fn deliver_report(state: &AppState, title: &str, text: &str) -> Option<NotifyReport> {
    let n = Notification {
        title: title.to_string(),
        body: text.to_string(),
        level: NotifyLevel::Alert,
        url: None,
        plugin: String::new(),
    };
    let r = state.kernel.notify(n).await.ok()?;
    for (name, why) in &r.failed {
        tracing::warn!("channel {name}: {why}");
    }
    if r.failed
        .iter()
        .any(|(name, _)| name.starts_with(WEBPUSH) && name[WEBPUSH.len()..].starts_with(':'))
    {
        sweep_gone_devices(state).await;
    }
    Some(r)
}

/// Deletes the browser subscriptions `notify.webpush` found unsubscribed (the adopted table is read-only to the
/// plugin, so the app removes them, as it did when it sent pushes itself). Returns how many went.
pub async fn sweep_gone_devices(state: &AppState) -> u64 {
    let gone: Vec<i64> = match sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT sub_id FROM {GONE_TABLE}"
    )))
    .fetch_all(&state.db)
    .await
    {
        Ok(v) => v,
        Err(_) => return 0, // the plugin never ran here: no table yet
    };
    if gone.is_empty() {
        return 0;
    }
    let mut removed = 0;
    let r: sqlx::Result<()> = async {
        let mut tx = state.db.begin().await?;
        for id in &gone {
            removed += sqlx::query("DELETE FROM push_subscriptions WHERE id = ?")
                .bind(id)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM {GONE_TABLE} WHERE sub_id = ?"
            )))
            .bind(id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await
    }
    .await;
    if let Err(e) = r {
        tracing::warn!("unsubscribed push devices not removed: {e}");
        return 0;
    }
    if removed > 0 {
        tracing::info!("removed {removed} push device(s) that unsubscribed");
    }
    changed(state, "push_subscriptions").await;
    removed
}

/// Tells the `notify.*` plugins that the app wrote an adopted table, so they rebuild their services now.
pub async fn changed(state: &AppState, table: &str) {
    if let Err(e) = state
        .kernel
        .emit(AdoptedChanged {
            table: table.into(),
        })
        .await
    {
        tracing::warn!("adopted.changed for {table} not emitted: {e:#}");
    }
}

#[cfg(test)]
mod tests;
