//! The owner's journal as plugins read it: trade notes and tags, planned and seen stops, the rule settings,
//! sent alerts and the live view. Implemented by the app over its tables ([`JournalStore`]) until the
//! journal itself becomes plugins; plugins read through [`Ctx::journal`](crate::Ctx::journal), which checks:
//!
//! | call | needs |
//! |---|---|
//! | [`Journal::notes`] | `read:notes` (tags only with `read:tags`) |
//! | [`Journal::stops`] | `read:plans` |
//! | [`Journal::rules`] | `read:rules` |
//! | [`Journal::set_rules`] | `write:rules` |
//! | [`Journal::alerts`] | `read:alerts` |
//! | [`Journal::set_alert_advice`] | `write:alerts` |
//! | [`Journal::live`] | `read:trades` |
//!
//! Without `read:accounts.labels`, account labels in free text become `[account]` and string `account` fields
//! are removed. A filtered `read:trades{accounts=[..]}` grant also narrows notes, stops, alerts and the live
//! view to those accounts.

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ctx::Ctx;
use crate::error::{KernelError, Result};
use crate::events::Dir;
use crate::permissions::Permission;
use crate::stores::trade_scope;

/// What the owner wrote on a closed trade.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NoteRecord {
    pub account: i64,
    /// The trip key, as in [`TripRecord`](crate::TripRecord).
    pub key: String,
    pub text: String,
    /// The owner's own tags; empty without `read:tags`.
    pub tags: Vec<String>,
    /// Went to plan (true), did not (false), unmarked (None).
    pub plan: Option<bool>,
    /// The stop the owner wrote down.
    pub stop: Option<f64>,
}

/// Where a stop price came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopSource {
    /// The plan written while the position was open.
    Plan,
    /// The first stop order the live monitor saw.
    Monitor,
}

/// A stop for a position, matched to trips by account, base, direction and open time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StopRecord {
    pub account: i64,
    pub base: String,
    pub dir: Dir,
    pub opened_ms: i64,
    pub stop: f64,
    pub source: StopSource,
}

/// Which sent alerts to read. Empty fields do not filter.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertQuery {
    pub from_ms: Option<i64>,
    /// Exclusive.
    pub to_ms: Option<i64>,
    pub rule: Option<String>,
    /// Rules to leave out (e.g. `order`).
    pub exclude_rules: Vec<String>,
    pub key: Option<String>,
    /// Only alerts with an id above this.
    pub after_id: Option<i64>,
    /// Only alerts that already have advice (true) or have none (false).
    pub with_advice: Option<bool>,
    /// Newest first, at most this many (capped at 10 000).
    pub limit: Option<u32>,
}

/// A rule alert the app sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertRecord {
    pub id: i64,
    pub ts: i64,
    pub account: Option<i64>,
    pub rule: String,
    /// What the alert is about (rule, account and position), for de-duplication.
    pub key: String,
    /// The structured alert. Labels removed without `read:accounts.labels`.
    pub message: Value,
    /// The text that was sent.
    pub text: String,
    pub advice: Option<String>,
}

/// One open position in the live view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveViewPosition {
    /// The monitor's `<account>|<inst>|<dir>`; with `|<opened_ms>` it is the `trade.opened` key.
    pub key: String,
    pub account: i64,
    pub inst: String,
    pub base: String,
    pub dir: Dir,
    pub opened_ms: i64,
    pub entry: f64,
    pub mark: f64,
    pub qty: f64,
    pub notional: f64,
    /// Largest notional while open.
    pub max_notional: f64,
    pub upl: f64,
    /// Share of the position the stop orders cover, 0–1.
    pub stop_frac: f64,
    /// Loss if the stops fill, USD.
    pub stop_loss: f64,
    pub leverage: Option<f64>,
    /// Set for a position that closed since (kept in the view for a while).
    pub closed_ms: Option<i64>,
}

/// The live monitor's last check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveView {
    pub ts: i64,
    /// Today's realized result per account, USD.
    pub day_pnl: Vec<(i64, f64)>,
    pub daily_limit: f64,
    pub max_loss: f64,
    pub open_orders: usize,
    pub positions: Vec<LiveViewPosition>,
}

/// The journal data the app keeps. Plugins read through [`Journal`].
#[async_trait]
pub trait JournalStore: Send + Sync + 'static {
    async fn notes(&self) -> Result<Vec<NoteRecord>>;
    async fn stops(&self) -> Result<Vec<StopRecord>>;
    /// The rule settings (the JSON the Rules page edits), with the current time zone offset.
    async fn rules(&self) -> Result<Value>;
    /// Validates and saves; the saved rules come back. A bad value is `KernelError::InvalidConfig`.
    async fn set_rules(&self, rules: Value) -> Result<Value>;
    async fn alerts(&self, q: &AlertQuery) -> Result<Vec<AlertRecord>>;
    async fn set_alert_advice(&self, id: i64, advice: &str) -> Result<()>;
    async fn live(&self) -> Result<Option<LiveView>>;
}

/// A plugin's access to the journal, checked against its grants.
#[derive(Clone)]
pub struct Journal {
    ctx: Ctx,
}

fn read(object: &str) -> Permission {
    Permission::Read {
        object: object.into(),
        accounts: None,
    }
}

impl Journal {
    pub(crate) fn new(ctx: Ctx) -> Journal {
        Journal { ctx }
    }

    fn store(&self) -> Result<Arc<dyn JournalStore>> {
        self.ctx
            .kernel()?
            .journal
            .clone()
            .ok_or_else(|| KernelError::Unavailable("no journal store".into()).into())
    }

    /// Accounts the plugin may read; `None` = all.
    fn accounts(&self) -> Option<Vec<i64>> {
        match trade_scope(self.ctx.grants()) {
            Some(None) => None,
            Some(Some(a)) => Some(a.iter().filter_map(|x| x.parse().ok()).collect()),
            // Without read:trades, nothing tied to an account.
            None => Some(Vec::new()),
        }
    }

    fn labels(&self) -> Option<Vec<String>> {
        if self.ctx.grants().allows_read("accounts.labels", None) {
            return None;
        }
        self.ctx.kernel().ok().map(|k| k.labels.labels())
    }

    fn strip(&self, text: &str, labels: &Option<Vec<String>>) -> String {
        match labels {
            Some(l) => crate::llm::strip_labels(text, l),
            None => text.to_string(),
        }
    }

    /// Notes on closed trades.
    pub async fn notes(&self) -> Result<Vec<NoteRecord>> {
        self.ctx.require(&read("notes"))?;
        let tags = self.ctx.grants().allows_read("tags", None);
        let allowed = self.accounts();
        let labels = self.labels();
        let mut rows = self.store()?.notes().await?;
        rows.retain(|n| allowed.as_ref().is_none_or(|a| a.contains(&n.account)));
        for n in &mut rows {
            n.text = self.strip(&n.text, &labels);
            if !tags {
                n.tags.clear();
            } else if labels.is_some() {
                n.tags = n.tags.iter().map(|t| self.strip(t, &labels)).collect();
            }
        }
        Ok(rows)
    }

    /// Planned stops, and the first stops the monitor saw.
    pub async fn stops(&self) -> Result<Vec<StopRecord>> {
        self.ctx.require(&read("plans"))?;
        let allowed = self.accounts();
        let mut rows = self.store()?.stops().await?;
        rows.retain(|n| allowed.as_ref().is_none_or(|a| a.contains(&n.account)));
        Ok(rows)
    }

    /// The rule settings.
    pub async fn rules(&self) -> Result<Value> {
        self.ctx.require(&read("rules"))?;
        let mut v = self.store()?.rules().await?;
        if let Some(l) = self.labels() {
            strip_value(&mut v, &l);
        }
        Ok(v)
    }

    /// Saves new rule settings. Only for plugins with `write:rules`, and only after the owner confirmed.
    pub async fn set_rules(&self, rules: Value) -> Result<Value> {
        let p = Permission::Write {
            object: "rules".into(),
        };
        self.ctx.require(&p)?;
        let saved = self.store()?.set_rules(rules).await?;
        self.ctx.allow(&p.to_string());
        Ok(saved)
    }

    /// Sent alerts, newest first.
    pub async fn alerts(&self, mut q: AlertQuery) -> Result<Vec<AlertRecord>> {
        self.ctx.require(&read("alerts"))?;
        q.limit = Some(q.limit.unwrap_or(1000).min(10_000));
        let allowed = self.accounts();
        let labels = self.labels();
        let mut rows = self.store()?.alerts(&q).await?;
        rows.retain(|r| match (&allowed, r.account) {
            (None, _) => true,
            (Some(a), Some(acc)) => a.contains(&acc),
            (Some(_), None) => true,
        });
        if let Some(l) = &labels {
            for r in &mut rows {
                remove_account_fields(&mut r.message);
                strip_value(&mut r.message, l);
                r.text = crate::llm::strip_labels(&r.text, l);
                if let Some(a) = &mut r.advice {
                    *a = crate::llm::strip_labels(a, l);
                }
            }
        }
        Ok(rows)
    }

    /// Adds advice to a sent alert.
    pub async fn set_alert_advice(&self, id: i64, advice: &str) -> Result<()> {
        self.ctx.require(&Permission::Write {
            object: "alerts".into(),
        })?;
        self.store()?.set_alert_advice(id, advice).await
    }

    /// The live monitor's last check (no labels in it).
    pub async fn live(&self) -> Result<Option<LiveView>> {
        if trade_scope(self.ctx.grants()).is_none() {
            return Err(self.ctx.deny(read("trades").to_string()));
        }
        let allowed = self.accounts();
        let mut v = self.store()?.live().await?;
        if let (Some(v), Some(a)) = (&mut v, &allowed) {
            v.positions.retain(|p| a.contains(&p.account));
            v.day_pnl.retain(|(acc, _)| a.contains(acc));
        }
        Ok(v)
    }
}

/// Replaces labels in every string of `v`.
pub fn strip_value(v: &mut Value, labels: &[String]) {
    match v {
        Value::String(s) => {
            let t = crate::llm::strip_labels(s, labels);
            if t != *s {
                *s = t;
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| strip_value(x, labels)),
        Value::Object(o) => o.values_mut().for_each(|x| strip_value(x, labels)),
        _ => {}
    }
}

/// Removes string `account` fields (an alert's account label), at any depth.
pub fn remove_account_fields(v: &mut Value) {
    match v {
        Value::Object(m) => {
            if m.get("account").is_some_and(Value::is_string) {
                m.remove("account");
            }
            m.values_mut().for_each(remove_account_fields);
        }
        Value::Array(a) => a.iter_mut().for_each(remove_account_fields),
        _ => {}
    }
}
