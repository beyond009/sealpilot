//! Single rows of the app's `settings` table that an official plugin took over with its feature, read and
//! written in place (no data moves). The list is kernel code, like the adoptable tables: a plugin cannot
//! claim a row by itself. Plugin ids with these prefixes are reserved to official plugins.

use crate::ctx::Ctx;
use crate::error::{KernelError, Result};

/// `(plugin, settings key)`.
pub(crate) static SETTINGS_ROWS: &[(&str, &str)] = &[
    // The MCP connector's switch and token hash.
    ("mcp.server", "mcp"),
    // The local day the weekly review last went out.
    ("ai.weekly", "last_weekly_day"),
    // When a rule limit the trial scorecard reads last changed. The app writes it when the rules are saved;
    // `sealpilot.trial` only reads it.
    ("sealpilot.trial", "rule_thresholds_changed_at"),
    // The owner's own tags and the preset tags they hid.
    ("journal.notes", "journal_tags"),
];

/// One `settings` row owned by the plugin.
pub struct LegacySetting {
    ctx: Ctx,
    key: &'static str,
}

impl LegacySetting {
    pub(crate) fn open(ctx: &Ctx, key: &str) -> Result<LegacySetting> {
        let Some((_, k)) = SETTINGS_ROWS
            .iter()
            .find(|(p, k)| *p == ctx.id() && *k == key)
        else {
            return Err(ctx.deny(format!("settings:{key}")));
        };
        Ok(LegacySetting {
            ctx: ctx.clone(),
            key: k,
        })
    }

    pub async fn get(&self) -> Result<Option<String>> {
        let k = self.ctx.kernel()?;
        Ok(
            sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
                .bind(self.key)
                .fetch_optional(&k.pool)
                .await?,
        )
    }

    pub async fn set(&self, value: &str) -> Result<()> {
        if self.ctx.is_disposed() {
            return Err(KernelError::Disposed.into());
        }
        let k = self.ctx.kernel()?;
        sqlx::query(
            "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )
        .bind(self.key)
        .bind(value)
        .execute(&k.pool)
        .await?;
        Ok(())
    }
}
