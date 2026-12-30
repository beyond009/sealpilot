//! SQLite persistence for `sealpilot.price-alerts` inside its own `p_sealpilot_price_alerts__*` tables.

use sealpilot_kernel::{Ctx, Migration, Result};
use serde_json::{json, Map, Value};

use crate::eval::{Direction, PriceAlert, RepeatMode, TriggerRecord};

pub fn migrations(prefix: &str) -> Vec<Migration> {
    vec![
        Migration::new(
            1,
            "init",
            format!(
                "CREATE TABLE {prefix}alerts (\n\
                id INTEGER PRIMARY KEY AUTOINCREMENT,\n\
                exchange TEXT NOT NULL,\n\
                inst TEXT NOT NULL,\n\
                direction TEXT NOT NULL CHECK (direction IN ('above', 'below')),\n\
                target_px REAL NOT NULL,\n\
                mode TEXT NOT NULL DEFAULT 'once' CHECK (mode IN ('once', 'repeat')),\n\
                cooldown_min INTEGER NOT NULL DEFAULT 60,\n\
                note TEXT NOT NULL DEFAULT '',\n\
                enabled INTEGER NOT NULL DEFAULT 1,\n\
                trigger_count INTEGER NOT NULL DEFAULT 0,\n\
                last_triggered_at INTEGER,\n\
                last_triggered_px REAL,\n\
                created_at INTEGER NOT NULL,\n\
                updated_at INTEGER NOT NULL\n\
            );\n\
            CREATE INDEX {prefix}alerts_active_idx ON {prefix}alerts (enabled, exchange, inst);\n\
            CREATE TABLE {prefix}history (\n\
                id INTEGER PRIMARY KEY AUTOINCREMENT,\n\
                alert_id INTEGER,\n\
                exchange TEXT NOT NULL,\n\
                inst TEXT NOT NULL,\n\
                direction TEXT NOT NULL,\n\
                target_px REAL NOT NULL,\n\
                triggered_px REAL NOT NULL,\n\
                note TEXT NOT NULL DEFAULT '',\n\
                triggered_at INTEGER NOT NULL,\n\
                delivered INTEGER NOT NULL DEFAULT 0,\n\
                failed INTEGER NOT NULL DEFAULT 0,\n\
                delivery_error TEXT\n\
            );\n\
            CREATE INDEX {prefix}history_ts_idx ON {prefix}history (triggered_at DESC);"
            ),
        ),
        Migration::new(
            2,
            "disabled_reason",
            format!("ALTER TABLE {prefix}alerts ADD COLUMN disabled_reason TEXT;"),
        ),
    ]
}

fn as_i64(r: &Map<String, Value>, k: &str) -> i64 {
    r.get(k).and_then(Value::as_i64).unwrap_or(0)
}

fn as_opt_i64(r: &Map<String, Value>, k: &str) -> Option<i64> {
    r.get(k).and_then(Value::as_i64)
}

fn as_f64(r: &Map<String, Value>, k: &str) -> f64 {
    r.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}

fn as_opt_f64(r: &Map<String, Value>, k: &str) -> Option<f64> {
    r.get(k).and_then(Value::as_f64)
}

fn as_str(r: &Map<String, Value>, k: &str) -> String {
    r.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn as_opt_str(r: &Map<String, Value>, k: &str) -> Option<String> {
    r.get(k).and_then(Value::as_str).map(ToString::to_string)
}

fn alert_of(r: &Map<String, Value>) -> PriceAlert {
    let exchange = as_str(r, "exchange");
    let raw = as_str(r, "inst");
    let inst = crate::eval::canonical_inst(&exchange, &raw).unwrap_or(raw);
    PriceAlert {
        id: as_i64(r, "id"),
        exchange,
        inst,
        direction: Direction::parse(&as_str(r, "direction")).unwrap_or(Direction::Above),
        target_px: as_f64(r, "target_px"),
        mode: RepeatMode::parse(&as_str(r, "mode")).unwrap_or(RepeatMode::Once),
        cooldown_min: as_i64(r, "cooldown_min"),
        note: as_str(r, "note"),
        enabled: as_i64(r, "enabled") != 0,
        disabled_reason: as_opt_str(r, "disabled_reason"),
        trigger_count: as_i64(r, "trigger_count"),
        last_triggered_at: as_opt_i64(r, "last_triggered_at"),
        last_triggered_px: as_opt_f64(r, "last_triggered_px"),
        created_at: as_i64(r, "created_at"),
        updated_at: as_i64(r, "updated_at"),
    }
}

fn history_of(r: &Map<String, Value>) -> TriggerRecord {
    TriggerRecord {
        id: as_i64(r, "id"),
        alert_id: as_opt_i64(r, "alert_id"),
        exchange: as_str(r, "exchange"),
        inst: as_str(r, "inst"),
        direction: Direction::parse(&as_str(r, "direction")).unwrap_or(Direction::Above),
        target_px: as_f64(r, "target_px"),
        triggered_px: as_f64(r, "triggered_px"),
        note: as_str(r, "note"),
        triggered_at: as_i64(r, "triggered_at"),
        delivered: as_i64(r, "delivered"),
        failed: as_i64(r, "failed"),
        delivery_error: as_opt_str(r, "delivery_error"),
    }
}

pub struct NewAlert<'a> {
    pub exchange: &'a str,
    pub inst: &'a str,
    pub direction: Direction,
    pub target_px: f64,
    pub mode: RepeatMode,
    pub cooldown_min: i64,
    pub note: &'a str,
    pub enabled: bool,
    pub now_ms: i64,
}

pub struct UpdateAlert<'a> {
    pub disabled_reason: Option<&'a str>,
    pub direction: Direction,
    pub target_px: f64,
    pub mode: RepeatMode,
    pub cooldown_min: i64,
    pub note: &'a str,
    pub enabled: bool,
    pub now_ms: i64,
}

pub async fn list_alerts(ctx: &Ctx) -> Result<Vec<PriceAlert>> {
    let p = ctx.db().prefix().to_string();
    let rows = ctx
        .db()
        .fetch_all(
            &format!(
                "SELECT id, exchange, inst, direction, target_px, mode, cooldown_min, note, \
                 enabled, disabled_reason, trigger_count, last_triggered_at, last_triggered_px, created_at, updated_at \
                 FROM {p}alerts ORDER BY enabled DESC, updated_at DESC, id DESC"
            ),
            &[],
        )
        .await?;
    Ok(rows.iter().map(alert_of).collect())
}

pub async fn list_enabled_alerts(ctx: &Ctx) -> Result<Vec<PriceAlert>> {
    let p = ctx.db().prefix().to_string();
    let rows = ctx
        .db()
        .fetch_all(
            &format!(
                "SELECT id, exchange, inst, direction, target_px, mode, cooldown_min, note, \
                 enabled, disabled_reason, trigger_count, last_triggered_at, last_triggered_px, created_at, updated_at \
                 FROM {p}alerts WHERE enabled = 1 ORDER BY id ASC"
            ),
            &[],
        )
        .await?;
    Ok(rows.iter().map(alert_of).collect())
}

pub async fn get_alert(ctx: &Ctx, id: i64) -> Result<Option<PriceAlert>> {
    let p = ctx.db().prefix().to_string();
    let row = ctx
        .db()
        .fetch_optional(
            &format!(
                "SELECT id, exchange, inst, direction, target_px, mode, cooldown_min, note, \
                 enabled, disabled_reason, trigger_count, last_triggered_at, last_triggered_px, created_at, updated_at \
                 FROM {p}alerts WHERE id = ?"
            ),
            &[json!(id)],
        )
        .await?;
    Ok(row.as_ref().map(alert_of))
}

pub async fn create_alert(ctx: &Ctx, a: NewAlert<'_>) -> Result<PriceAlert> {
    let p = ctx.db().prefix().to_string();
    let row = ctx
        .db()
        .fetch_optional(
            &format!(
                "INSERT INTO {p}alerts \
                 (exchange, inst, direction, target_px, mode, cooldown_min, note, enabled, \
                  disabled_reason, trigger_count, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?) \
                 RETURNING id, exchange, inst, direction, target_px, mode, cooldown_min, note, \
                 enabled, disabled_reason, trigger_count, last_triggered_at, last_triggered_px, created_at, updated_at"
            ),
            &[
                json!(a.exchange),
                json!(a.inst),
                json!(a.direction.as_str()),
                json!(a.target_px),
                json!(a.mode.as_str()),
                json!(a.cooldown_min),
                json!(a.note),
                json!(if a.enabled { 1 } else { 0 }),
                json!((!a.enabled).then_some("manual")),
                json!(a.now_ms),
                json!(a.now_ms),
            ],
        )
        .await?;
    let row = row.ok_or_else(|| anyhow::anyhow!("inserted alert row not returned"))?;
    Ok(alert_of(&row))
}

pub async fn update_alert(ctx: &Ctx, id: i64, a: UpdateAlert<'_>) -> Result<Option<PriceAlert>> {
    let p = ctx.db().prefix().to_string();
    let row = ctx
        .db()
        .fetch_optional(
            &format!(
                "UPDATE {p}alerts \
                 SET direction = ?, target_px = ?, mode = ?, cooldown_min = ?, note = ?, \
                     enabled = ?, disabled_reason = ?, updated_at = ? \
                 WHERE id = ? \
                 RETURNING id, exchange, inst, direction, target_px, mode, cooldown_min, note, \
                 enabled, disabled_reason, trigger_count, last_triggered_at, last_triggered_px, created_at, updated_at"
            ),
            &[
                json!(a.direction.as_str()),
                json!(a.target_px),
                json!(a.mode.as_str()),
                json!(a.cooldown_min),
                json!(a.note),
                json!(if a.enabled { 1 } else { 0 }),
                json!(a.disabled_reason),
                json!(a.now_ms),
                json!(id),
            ],
        )
        .await?;
    Ok(row.as_ref().map(alert_of))
}

pub async fn delete_alert(ctx: &Ctx, id: i64) -> Result<bool> {
    let p = ctx.db().prefix().to_string();
    let affected = ctx
        .db()
        .execute(&format!("DELETE FROM {p}alerts WHERE id = ?"), &[json!(id)])
        .await?;
    Ok(affected > 0)
}

/// Caller holds the engine state lock through both writes and snapshot reads.
/// Stage history first so an insert failure never consumes a one-shot.
pub async fn record_trigger(
    ctx: &Ctx,
    alert: &PriceAlert,
    mark: f64,
    now: i64,
    max_history: u32,
) -> Result<i64> {
    let p = ctx.db().prefix().to_string();
    let row = ctx
        .db()
        .fetch_optional(
            &format!(
        "INSERT INTO {p}history (alert_id, exchange, inst, direction, target_px, triggered_px, note,
         triggered_at, delivered, failed, delivery_error)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, 0, 'pending') RETURNING id"),
            &[
                json!(alert.id),
                json!(alert.exchange),
                json!(alert.inst),
                json!(alert.direction.as_str()),
                json!(alert.target_px),
                json!(mark),
                json!(alert.note),
                json!(now),
            ],
        )
        .await?;
    let id = row
        .as_ref()
        .and_then(|r| as_opt_i64(r, "id"))
        .ok_or_else(|| anyhow::anyhow!("missing history id"))?;
    let once = alert.mode == RepeatMode::Once;
    let result = ctx.db().execute(&format!(
        "UPDATE {p}alerts SET enabled = ?, disabled_reason = ?, trigger_count = trigger_count + 1,
         last_triggered_at = ?, last_triggered_px = ?, updated_at = ? WHERE id = ? AND enabled = 1"),
        &[json!(i64::from(!once)), json!(once.then_some("triggered")), json!(now), json!(mark), json!(now), json!(alert.id)]).await;
    if !matches!(result, Ok(1)) {
        ctx.db()
            .execute(
                &format!("DELETE FROM {p}history WHERE id = ?"),
                &[json!(id)],
            )
            .await?;
        result?;
        anyhow::bail!("alert no longer enabled");
    }
    if let Err(e) = ctx
        .db()
        .execute(
            &format!(
                "DELETE FROM {p}history WHERE id NOT IN
         (SELECT id FROM {p}history ORDER BY triggered_at DESC, id DESC LIMIT ?)"
            ),
            &[json!(max_history.max(1))],
        )
        .await
    {
        tracing::warn!("failed to trim price alert history: {e:#}");
    }
    Ok(id)
}

pub async fn update_history_delivery(
    ctx: &Ctx,
    id: i64,
    delivered: i64,
    failed: i64,
    delivery_error: Option<&str>,
) -> Result<()> {
    let p = ctx.db().prefix().to_string();
    ctx.db()
        .execute(
            &format!(
                "UPDATE {p}history SET delivered = ?, failed = ?, delivery_error = ? WHERE id = ?"
            ),
            &[
                json!(delivered),
                json!(failed),
                json!(delivery_error),
                json!(id),
            ],
        )
        .await?;
    Ok(())
}

pub async fn list_history(ctx: &Ctx, limit: u32) -> Result<Vec<TriggerRecord>> {
    let p = ctx.db().prefix().to_string();
    let rows = ctx
        .db()
        .fetch_all(
            &format!(
                "SELECT id, alert_id, exchange, inst, direction, target_px, triggered_px, note, \
                 triggered_at, delivered, failed, delivery_error \
                 FROM {p}history ORDER BY triggered_at DESC, id DESC LIMIT ?"
            ),
            &[json!(limit.clamp(1, 2000) as i64)],
        )
        .await?;
    Ok(rows.iter().map(history_of).collect())
}

pub async fn clear_history(ctx: &Ctx) -> Result<u64> {
    let p = ctx.db().prefix().to_string();
    ctx.db()
        .execute(&format!("DELETE FROM {p}history"), &[])
        .await
}
