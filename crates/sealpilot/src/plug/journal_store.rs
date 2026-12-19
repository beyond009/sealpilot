//! The kernel's [`JournalStore`] over the app's tables: trade notes, position plans and the stops the monitor
//! saw, the rule settings, the alerts sent, and the live monitor's last check. The kernel checks each plugin's
//! grants and masks account labels before anything here reaches a plugin.

use std::collections::BTreeMap;

use async_trait::async_trait;
use sealpilot_core::query::dir_of;
use sealpilot_core::RuleSettings;
use sealpilot_kernel::journal::{
    AlertQuery, AlertRecord, JournalStore, LiveView, LiveViewPosition, NoteRecord, StopRecord,
    StopSource,
};
use sealpilot_kernel::{KernelError, Result};
use serde_json::Value;
use sqlx::QueryBuilder;

use super::stores::dir;
use super::StateCell;

pub struct AppJournal {
    pub cell: StateCell,
}

/// The account an alert is about: a label in its message, or an account id in its key.
fn alert_account(message: &Value, key: &str, names: &BTreeMap<i64, String>) -> Option<i64> {
    let label = message
        .get("account")
        .or_else(|| message.get("pos").and_then(|p| p.get("account")))
        .and_then(Value::as_str);
    if let Some(l) = label {
        if let Some((id, _)) = names.iter().find(|(_, n)| n.as_str() == l) {
            return Some(*id);
        }
    }
    key.split('|')
        .find_map(|p| p.parse::<i64>().ok().filter(|id| names.contains_key(id)))
}

#[async_trait]
impl JournalStore for AppJournal {
    async fn notes(&self) -> Result<Vec<NoteRecord>> {
        let s = self.cell.get()?;
        #[allow(clippy::type_complexity)]
        let rows: Vec<(i64, String, String, String, Option<i64>, Option<f64>)> =
            sqlx::query_as("SELECT account_id, trip_key, note, tags, plan, stop FROM trip_notes")
                .fetch_all(&s.db)
                .await?;
        Ok(rows
            .into_iter()
            .map(|(account, key, text, tags, plan, stop)| NoteRecord {
                account,
                key,
                text: text.trim().chars().take(2000).collect(),
                tags: serde_json::from_str(&tags).unwrap_or_default(),
                plan: plan.map(|p| p != 0),
                stop,
            })
            .collect())
    }

    async fn stops(&self) -> Result<Vec<StopRecord>> {
        let s = self.cell.get()?;
        let planned: Vec<(i64, String, String, i64, f64)> = sqlx::query_as(
            "SELECT account_id, base, dir, opened_ms, stop FROM position_plans WHERE stop > 0",
        )
        .fetch_all(&s.db)
        .await?;
        let seen: Vec<(i64, String, String, i64, f64)> = sqlx::query_as(
            "SELECT account_id, base, dir, opened_ms, first_stop_px FROM trip_stop_cover WHERE first_stop_px IS NOT NULL",
        )
        .fetch_all(&s.db)
        .await?;
        let rows = |v: Vec<(i64, String, String, i64, f64)>, source: StopSource| {
            v.into_iter()
                .filter_map(move |(account, base, d, opened_ms, stop)| {
                    Some(StopRecord {
                        account,
                        base,
                        dir: dir(dir_of(&d)?),
                        opened_ms,
                        stop,
                        source,
                    })
                })
                .collect::<Vec<_>>()
        };
        let mut out = rows(planned, StopSource::Plan);
        out.extend(rows(seen, StopSource::Monitor));
        Ok(out)
    }

    async fn rules(&self) -> Result<Value> {
        let s = self.cell.get()?;
        let r = crate::api::load_rules(&s)
            .await
            .map_err(|_| KernelError::Unavailable("the rules cannot be read".into()))?;
        Ok(serde_json::to_value(r)?)
    }

    async fn set_rules(&self, rules: Value) -> Result<Value> {
        let s = self.cell.get()?;
        let r: RuleSettings = serde_json::from_value(rules)
            .map_err(|e| KernelError::InvalidConfig(vec![e.to_string()]))?;
        let saved = crate::api::update_rules(&s, r).await.map_err(|p| {
            if p.is_empty() {
                KernelError::Unavailable("the rules cannot be saved".into())
            } else {
                KernelError::InvalidConfig(p.into_iter().map(String::from).collect())
            }
        })?;
        Ok(serde_json::to_value(saved)?)
    }

    async fn alerts(&self, q: &AlertQuery) -> Result<Vec<AlertRecord>> {
        let s = self.cell.get()?;
        let names: BTreeMap<i64, String> = sqlx::query_as("SELECT id, label FROM accounts")
            .fetch_all(&s.db)
            .await?
            .into_iter()
            .collect();
        let mut b = QueryBuilder::new(
            "SELECT id, ts, rule, key, message, text, advice FROM alerts WHERE 1 = 1",
        );
        if let Some(t) = q.from_ms {
            b.push(" AND ts >= ").push_bind(t);
        }
        if let Some(t) = q.to_ms {
            b.push(" AND ts < ").push_bind(t);
        }
        if let Some(r) = &q.rule {
            b.push(" AND rule = ").push_bind(r.clone());
        }
        for r in &q.exclude_rules {
            b.push(" AND rule != ").push_bind(r.clone());
        }
        if let Some(k) = &q.key {
            b.push(" AND key = ").push_bind(k.clone());
        }
        if let Some(id) = q.after_id {
            b.push(" AND id > ").push_bind(id);
        }
        match q.with_advice {
            Some(true) => {
                b.push(" AND advice IS NOT NULL");
            }
            Some(false) => {
                b.push(" AND advice IS NULL");
            }
            None => {}
        }
        b.push(" ORDER BY id DESC LIMIT ")
            .push_bind(q.limit.unwrap_or(1000) as i64);
        #[allow(clippy::type_complexity)]
        let rows: Vec<(i64, i64, String, String, String, String, Option<String>)> =
            b.build_query_as().fetch_all(&s.db).await?;
        Ok(rows
            .into_iter()
            .map(|(id, ts, rule, key, message, text, advice)| {
                let message: Value = serde_json::from_str(&message).unwrap_or(Value::Null);
                AlertRecord {
                    id,
                    ts,
                    account: alert_account(&message, &key, &names),
                    rule,
                    key,
                    message,
                    text,
                    advice,
                }
            })
            .collect())
    }

    async fn set_alert_advice(&self, id: i64, advice: &str) -> Result<()> {
        let s = self.cell.get()?;
        sqlx::query("UPDATE alerts SET advice = ? WHERE id = ?")
            .bind(advice)
            .bind(id)
            .execute(&s.db)
            .await?;
        Ok(())
    }

    async fn live(&self) -> Result<Option<LiveView>> {
        let s = self.cell.get()?;
        let v = s
            .monitor
            .view
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Ok(v.map(|v| LiveView {
            ts: v.ts,
            day_pnl: v.day_pnl.into_iter().collect(),
            daily_limit: v.daily_limit,
            max_loss: v.max_loss,
            open_orders: v.orders.len(),
            positions: v
                .trips
                .into_iter()
                .map(|t| LiveViewPosition {
                    key: t.key,
                    account: t.account,
                    inst: t.inst,
                    base: t.base,
                    dir: dir(t.dir),
                    opened_ms: t.opened_ms,
                    entry: t.entry,
                    mark: t.mark,
                    qty: t.qty,
                    notional: t.notional,
                    max_notional: t.max_notional,
                    upl: t.upl,
                    stop_frac: t.stop_frac,
                    stop_loss: t.stop_loss,
                    leverage: None,
                    closed_ms: t.closed_ms,
                })
                .collect(),
        }))
    }
}
