//! The owner's journal as plugins read it: trade notes and tags, plans and planned and seen stops, the rule
//! settings, sent alerts and the live view. Plugins read through [`Ctx::journal`](crate::Ctx::journal).
//!
//! Where the data comes from:
//!
//! - notes and tags: the [`NoteStore`] service (kind `notes`), provided by the built-in plugin `journal.notes`;
//! - plans and planned stops: the [`PlanStore`] service (kind `plans`), provided by `journal.plans`;
//! - the stops the monitor saw, the rules, the alerts and the live view: the app ([`JournalStore`]).
//!
//! While `journal.notes` or `journal.plans` is off, its part reads as empty, and [`Journal::status`] says so.
//! The two services are read through this facade only: [`Ctx::get`](crate::Ctx::get) refuses them, so the
//! grants and label masking below cannot be bypassed.
//!
//! | call | needs |
//! |---|---|
//! | [`Journal::status`] | nothing |
//! | [`Journal::notes`] | `read:notes` (tags only with `read:tags`) |
//! | [`Journal::plans`] | `read:plans` |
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
use crate::services::Service;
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
    /// The first stops the live monitor saw ([`StopSource::Monitor`]). Planned stops come from [`PlanStore`].
    async fn stops(&self) -> Result<Vec<StopRecord>>;
    /// The rule settings (the JSON the Rules page edits), with the current time zone offset.
    async fn rules(&self) -> Result<Value>;
    /// Validates and saves; the saved rules come back. A bad value is `KernelError::InvalidConfig`.
    async fn set_rules(&self, rules: Value) -> Result<Value>;
    async fn alerts(&self, q: &AlertQuery) -> Result<Vec<AlertRecord>>;
    async fn set_alert_advice(&self, id: i64, advice: &str) -> Result<()>;
    async fn live(&self) -> Result<Option<LiveView>>;
}

/// Trade notes and tags (service kind `notes`), provided by `journal.notes`. Read through [`Journal::notes`]
/// (the kernel and the app may read it directly).
#[async_trait]
pub trait NoteStore: Send + Sync + 'static {
    /// Every note, unfiltered and unmasked.
    async fn notes(&self) -> Result<Vec<NoteRecord>>;
}

impl Service for dyn NoteStore {
    const NAME: &'static str = "notes";
}

/// The plan the owner wrote while a position was open.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanRecord {
    pub account: i64,
    pub inst: String,
    pub base: String,
    pub dir: Dir,
    /// The live position's open time.
    pub opened_ms: i64,
    /// Why in.
    pub reason: String,
    pub stop: Option<f64>,
    pub target: Option<f64>,
    pub updated_at: i64,
}

/// Position plans (service kind `plans`), provided by `journal.plans`. Read through [`Journal::plans`] and
/// [`Journal::stops`].
#[async_trait]
pub trait PlanStore: Send + Sync + 'static {
    /// Every plan, unfiltered and unmasked.
    async fn plans(&self) -> Result<Vec<PlanRecord>>;
}

impl Service for dyn PlanStore {
    const NAME: &'static str = "plans";
}

/// Service kinds a plugin reads through [`Journal`] only, never with [`Ctx::get`](crate::Ctx::get).
pub(crate) const FACADE_ONLY: &[&str] = &["notes", "plans"];

/// Which journal plugins are on. A part that is off reads as empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalStatus {
    /// `journal.notes` provides notes and tags.
    pub notes: bool,
    /// `journal.plans` provides plans and planned stops.
    pub plans: bool,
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

    fn note_store(&self) -> Option<Arc<dyn NoteStore>> {
        self.ctx.kernel().ok()?.services.get::<dyn NoteStore>()
    }

    fn plan_store(&self) -> Option<Arc<dyn PlanStore>> {
        self.ctx.kernel().ok()?.services.get::<dyn PlanStore>()
    }

    /// Which journal plugins are on: a part that is off reads as empty rather than failing.
    pub fn status(&self) -> JournalStatus {
        JournalStatus {
            notes: self.note_store().is_some(),
            plans: self.plan_store().is_some(),
        }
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

    /// Notes on closed trades; empty while `journal.notes` is off.
    pub async fn notes(&self) -> Result<Vec<NoteRecord>> {
        self.ctx.require(&read("notes"))?;
        let tags = self.ctx.grants().allows_read("tags", None);
        let allowed = self.accounts();
        let labels = self.labels();
        let Some(store) = self.note_store() else {
            return Ok(Vec::new());
        };
        let mut rows = store.notes().await?;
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

    /// Plans written while positions were open; empty while `journal.plans` is off.
    pub async fn plans(&self) -> Result<Vec<PlanRecord>> {
        self.ctx.require(&read("plans"))?;
        let allowed = self.accounts();
        let labels = self.labels();
        let Some(store) = self.plan_store() else {
            return Ok(Vec::new());
        };
        let mut rows = store.plans().await?;
        rows.retain(|p| allowed.as_ref().is_none_or(|a| a.contains(&p.account)));
        for p in &mut rows {
            p.reason = self.strip(&p.reason, &labels);
        }
        Ok(rows)
    }

    /// Planned stops (while `journal.plans` is on), then the first stops the monitor saw.
    pub async fn stops(&self) -> Result<Vec<StopRecord>> {
        self.ctx.require(&read("plans"))?;
        let allowed = self.accounts();
        let mut rows: Vec<StopRecord> = match self.plan_store() {
            Some(p) => p
                .plans()
                .await?
                .into_iter()
                .filter_map(|p| {
                    Some(StopRecord {
                        account: p.account,
                        base: p.base,
                        dir: p.dir,
                        opened_ms: p.opened_ms,
                        stop: p.stop.filter(|s| *s > 0.0)?,
                        source: StopSource::Plan,
                    })
                })
                .collect(),
            None => Vec::new(),
        };
        if let Ok(store) = self.store() {
            rows.extend(store.stops().await?);
        }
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
