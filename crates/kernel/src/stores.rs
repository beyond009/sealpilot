//! The trade data plane and the other data services of RFC 0001 §7.
//!
//! - [`TradeStore`] and [`AccountStore`] are implemented by the app over its own tables. Plugins never get them
//!   directly: they read through [`Ctx::trades`] and [`Ctx::accounts`], which check `read:trades` (and its
//!   `accounts=[..]` filter) or `read:accounts`, cap the row count, and replace account labels with
//!   [`LABEL_MASK`] unless the plugin holds `read:accounts.labels`.
//! - [`HealthStore`] (`health.*`) is provided by a plugin and read by the app and by plugins that hold
//!   `read:health`.
//! - [`Locale`] is the owner's time zone, provided by the app.
//!
//! [`Ctx::trades`]: crate::Ctx::trades
//! [`Ctx::accounts`]: crate::Ctx::accounts

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ctx::Ctx;
use crate::error::{KernelError, Result};
use crate::events::{Dir, Side, Trip};
use crate::llm::LABEL_MASK;
use crate::permissions::Permission;
use crate::services::Service;

/// Most rows one trade or fill query returns.
pub const MAX_ROWS: u32 = 10_000;

/// Selects closed trips or fills. Empty or absent fields do not filter.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TradeQuery {
    /// Account ids; empty means every account the caller may read.
    pub accounts: Vec<i64>,
    pub inst: Option<String>,
    pub base: Option<String>,
    /// Ignored for fills.
    pub dir: Option<Dir>,
    /// Inclusive lower bound, ms (close time for trips, execution time for fills).
    pub from_ms: Option<i64>,
    /// Exclusive upper bound, ms.
    pub to_ms: Option<i64>,
    /// At most this many rows; capped at [`MAX_ROWS`].
    pub limit: Option<u32>,
}

/// Fills use the same filter as trips.
pub type FillQuery = TradeQuery;

impl TradeQuery {
    /// Does a row with these values match? For stores that filter in memory.
    pub fn matches(&self, account: i64, inst: &str, base: &str, dir: Option<Dir>, ts: i64) -> bool {
        (self.accounts.is_empty() || self.accounts.contains(&account))
            && self.inst.as_deref().is_none_or(|i| i == inst)
            && self
                .base
                .as_deref()
                .is_none_or(|b| b.eq_ignore_ascii_case(base))
            && match (self.dir, dir) {
                (Some(want), Some(have)) => want == have,
                _ => true,
            }
            && self.from_ms.is_none_or(|f| ts >= f)
            && self.to_ms.is_none_or(|t| ts < t)
    }

    /// The row cap: the requested limit, at most [`MAX_ROWS`].
    pub fn cap(&self) -> usize {
        self.limit.unwrap_or(MAX_ROWS).min(MAX_ROWS) as usize
    }
}

/// A closed round trip with its account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TripRecord {
    pub account: i64,
    /// The account's label, or [`LABEL_MASK`] for plugins without `read:accounts.labels`.
    pub account_label: String,
    pub trip: Trip,
    /// How the position was built up, from the trip's fills, when the store knows it (additive; absent for
    /// trips without fills, such as imported or carried ones).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adds: Option<AddCounts>,
}

/// The adds of a closed trip: orders that grew the position after the first one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddCounts {
    pub adds: u32,
    /// Adds made at a worse price than the average entry so far (adding to a loser).
    pub adds_to_loser: u32,
}

/// One execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FillRecord {
    pub account: i64,
    pub account_label: String,
    pub inst: String,
    pub ts: i64,
    pub side: Side,
    /// `both`, `long` or `short`.
    pub pos_side: String,
    pub px: f64,
    pub qty: f64,
    /// Signed fee, USD (a cost is negative).
    pub fee: f64,
    pub realized: f64,
    pub maker: bool,
    pub trade_id: String,
    pub order_id: String,
}

/// A funding payment or another account-level fee (additive, for exports).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IncomeRecord {
    pub account: i64,
    pub ts: i64,
    /// `funding`, `liquidation_fee` or `other`.
    pub kind: String,
    pub inst: String,
    /// USD, signed (a cost is negative).
    pub amount: f64,
    pub tx_id: String,
}

/// An open position as the live monitor last saw it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LivePosition {
    pub account: i64,
    pub account_label: String,
    pub key: String,
    pub inst: String,
    pub base: String,
    pub dir: Dir,
    pub qty: f64,
    pub avg_px: f64,
    pub upl: f64,
    pub notional: f64,
    pub leverage: Option<f64>,
    pub opened_ms: Option<i64>,
}

/// An exchange account. Keys are never part of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountInfo {
    pub id: i64,
    pub exchange: String,
    pub kind: String,
    /// The owner's label, or [`LABEL_MASK`] for plugins without `read:accounts.labels`.
    pub label: String,
}

/// Trips, fills and live positions, unfiltered. Implemented by the app; plugins read through [`Trades`].
#[async_trait]
pub trait TradeStore: Send + Sync + 'static {
    /// Closed trips matching `q`, newest close first, at most `q.cap()` rows.
    async fn trips(&self, q: &TradeQuery) -> Result<Vec<TripRecord>>;
    /// Fills matching `q`, newest first, at most `q.cap()` rows.
    async fn fills(&self, q: &FillQuery) -> Result<Vec<FillRecord>>;
    /// Open positions of these accounts (all when empty).
    async fn live(&self, accounts: &[i64]) -> Result<Vec<LivePosition>>;

    /// Funding and other income rows matching `q` (time = payment time), newest first, at most `q.cap()` rows.
    /// Additive: the default has none.
    async fn income(&self, _q: &TradeQuery) -> Result<Vec<IncomeRecord>> {
        Ok(Vec::new())
    }

    /// Closed trips as the app stores them (the [`Trip`] fields plus the app's own, such as `facts`), oldest
    /// open first: `(account, trip JSON)`. The default serializes [`TradeStore::trips`].
    async fn trips_json(&self, q: &TradeQuery) -> Result<Vec<(i64, serde_json::Value)>> {
        let mut rows = self.trips(q).await?;
        rows.sort_by_key(|r| r.trip.opened_ms);
        rows.into_iter()
            .map(|r| Ok((r.account, serde_json::to_value(&r.trip)?)))
            .collect()
    }
}

/// The exchange accounts. Implemented by the app; plugins read through [`Accounts`].
#[async_trait]
pub trait AccountStore: Send + Sync + 'static {
    async fn accounts(&self) -> Result<Vec<AccountInfo>>;
}

/// One day of health figures (`health.*` providers).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HealthDayRecord {
    /// Local day as days since 1970-01-01.
    pub day: i64,
    /// When the figures were last sent, ms.
    pub ts: i64,
    pub sleep_min: Option<f64>,
    pub hrv_ms: Option<f64>,
    pub resting_hr: Option<f64>,
    pub steps: Option<f64>,
}

/// The last send a health provider received, for its settings page.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HealthSend {
    pub at: i64,
    /// The body as sent (cut to 2000 characters). Never logged.
    pub raw: Option<String>,
    /// How it was read.
    pub parsed: Option<serde_json::Value>,
}

/// Daily health figures (RFC §7 `HealthStore`, kind `health`). Consumers need `read:health`.
#[async_trait]
pub trait HealthStore: Send + Sync + 'static {
    /// The latest days, newest first.
    async fn days(&self, limit: u32) -> Result<Vec<HealthDayRecord>>;
    /// The last send, if any.
    async fn last_send(&self) -> Result<Option<HealthSend>>;
}

impl Service for dyn HealthStore {
    const NAME: &'static str = "health";
}

/// Whether a health provider's connection (for `health.ios-shortcut`, the Shortcut's token) is set up.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HealthLinkState {
    pub token_set: bool,
    /// When the current token was made, ms.
    pub created_at: Option<i64>,
}

/// The owner's connection to a health provider (kind `health.link`): set it up, check a sender's token, cut it
/// off. Consumers need `write:health` as well as `read:health` (see [`WRITE_SERVICES`]): a token admits data,
/// and disconnecting may delete it.
#[async_trait]
pub trait HealthLink: Send + Sync + 'static {
    async fn state(&self) -> Result<HealthLinkState>;
    /// A new token, replacing any old one. Only its hash is kept; the token is returned once.
    async fn new_token(&self) -> Result<String>;
    /// Is `token` the current one? Compared in constant time.
    async fn check_token(&self, token: &str) -> Result<bool>;
    /// Stop accepting sends and forget the last send; `wipe` also deletes the stored days.
    async fn disconnect(&self, wipe: bool) -> Result<()>;
}

impl Service for dyn HealthLink {
    const NAME: &'static str = "health.link";
}

/// Service kinds whose consumers need a `write:` grant on top of `[inject]` (and `read:` where the object is
/// readable): `(service kind, write object)`.
pub const WRITE_SERVICES: &[(&str, &str)] = &[("health.link", "health")];

/// One daily state check-in.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CheckinRecord {
    /// When it was saved, ms.
    pub ts: i64,
    /// Local day, days since 1970-01-01.
    pub day: i64,
    /// 1–5.
    pub mood: u8,
    pub sleep: u8,
    pub stress: u8,
    pub tags: Vec<String>,
    pub note: String,
}

/// Daily state check-ins (kind `checkins`), provided by `ai.mind`. Consumers need `read:checkins`.
#[async_trait]
pub trait CheckinStore: Send + Sync + 'static {
    /// The latest check-ins, newest first.
    async fn checkins(&self, limit: u32) -> Result<Vec<CheckinRecord>>;
    /// Whether the owner has check-ins turned on.
    async fn enabled(&self) -> bool;
}

impl Service for dyn CheckinStore {
    const NAME: &'static str = "checkins";
}

/// A short note for the end-of-day report (kind `daily-note`), provided by `ai.daily` and read by the app.
#[async_trait]
pub trait DailyNote: Send + Sync + 'static {
    /// The note for the local day of `now_ms`, or `None` (off, nothing to say, the model failed).
    async fn note(&self, now_ms: i64) -> Option<String>;
}

impl Service for dyn DailyNote {
    const NAME: &'static str = "daily-note";
}

/// The owner's time zone (kind `locale`), provided by the app.
#[async_trait]
pub trait Locale: Send + Sync + 'static {
    /// Minutes east of UTC right now.
    async fn tz_offset_min(&self) -> i32;
    /// IANA zone name, or a `UTC±hh:mm` label when only an offset is set.
    async fn tz_name(&self) -> String;
    /// The address the owner reaches the app at (Settings), for links shown to them; `None` when unset.
    async fn app_url(&self) -> Option<String> {
        None
    }

    /// The owner's language for messages (notifications, the daily report): `en` or `zh` (additive).
    async fn lang(&self) -> String {
        "en".into()
    }
}

impl Service for dyn Locale {
    const NAME: &'static str = "locale";
}

/// Marker services, so `[inject] required = ["trades"]` waits until the app supplies a trade store. They hold
/// nothing: plugins read through [`Ctx::trades`](crate::Ctx::trades).
pub(crate) struct TradesAvailable;
impl Service for TradesAvailable {
    const NAME: &'static str = "trades";
}
pub(crate) struct AccountsAvailable;
impl Service for AccountsAvailable {
    const NAME: &'static str = "accounts";
}

/// Event kinds that carry trade data: listening needs `read:trades`, and a filtered grant only receives its
/// accounts' events.
pub const TRADE_EVENTS: &[&str] = &[
    "fill",
    "live.pass",
    "account.event",
    "trade.opened",
    "trade.updated",
    "trade.closed",
    "rule.broken",
    "note.saved",
    "plan.saved",
];

/// Journal events and the object a listener must also be allowed to read.
pub const JOURNAL_EVENTS: &[(&str, &str)] = &[("note.saved", "notes"), ("plan.saved", "plans")];

/// Which accounts a plugin may read trades of: `None` when it lacks `read:trades`, `Some(None)` for every
/// account, `Some(Some(ids))` for a filtered grant.
pub fn trade_scope(grants: &crate::Grants) -> Option<Option<Vec<String>>> {
    if grants.allows_read("trades", None) {
        Some(None)
    } else {
        grants.trade_accounts().map(|a| Some(a.to_vec()))
    }
}

/// The account an event payload is about, as the grant filter spells it (`"3"`), if it names one.
fn event_account(payload: &Value) -> Option<String> {
    payload.get("account").map(|a| match a {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => String::new(),
    })
}

/// May a plugin with these grants receive this event? Events that carry trade data need `read:trades`, and a
/// filtered `read:trades{accounts=[..]}` grant receives only payloads whose `account` it covers (a trade
/// event without an account is withheld). Other events are not account-scoped. The same rule serves kernel
/// listeners ([`Ctx::on`](crate::Ctx::on)) and the browser event stream ([`Kernel::may_receive`](crate::Kernel::may_receive)).
pub fn may_hear(grants: &crate::Grants, name: &str, payload: Option<&Value>) -> bool {
    if !TRADE_EVENTS.contains(&name) {
        return true;
    }
    match trade_scope(grants) {
        None => false,
        Some(None) => true,
        Some(Some(allowed)) => payload
            .and_then(event_account)
            .is_some_and(|a| allowed.contains(&a)),
    }
}

fn mask(label: &mut String, show: bool) {
    if !show {
        *label = LABEL_MASK.to_string();
    }
}

/// A plugin's read access to trips, fills and live positions, checked against its grants.
#[derive(Clone)]
pub struct Trades {
    ctx: Ctx,
}

impl Trades {
    pub(crate) fn new(ctx: Ctx) -> Trades {
        Trades { ctx }
    }

    /// Checks `read:trades` and narrows `accounts` to the grant: empty becomes every granted account; asking
    /// for an account outside a filtered grant is denied (and audited).
    fn narrow(&self, accounts: &mut Vec<i64>) -> Result<Option<Vec<i64>>> {
        let scope = match trade_scope(self.ctx.grants()) {
            None => {
                return Err(self.ctx.deny(
                    Permission::Read {
                        object: "trades".into(),
                        accounts: None,
                    }
                    .to_string(),
                ))
            }
            Some(s) => s,
        };
        let Some(allowed) = scope else {
            return Ok(None);
        };
        let allowed: Vec<i64> = allowed.iter().filter_map(|a| a.parse().ok()).collect();
        if accounts.is_empty() {
            *accounts = allowed.clone();
        } else if let Some(bad) = accounts.iter().find(|a| !allowed.contains(a)) {
            return Err(self.ctx.deny(format!("read:trades{{accounts=[{bad}]}}")));
        }
        Ok(Some(allowed))
    }

    fn store(&self) -> Result<Arc<dyn TradeStore>> {
        self.ctx
            .kernel()?
            .trades
            .clone()
            .ok_or_else(|| KernelError::Unavailable("no trade store".into()).into())
    }

    fn show_labels(&self) -> bool {
        self.ctx.grants().allows_read("accounts.labels", None)
    }

    /// Closed trips, newest first.
    pub async fn trips(&self, mut q: TradeQuery) -> Result<Vec<TripRecord>> {
        let allowed = self.narrow(&mut q.accounts)?;
        q.limit = Some(q.cap() as u32);
        let mut rows = self.store()?.trips(&q).await?;
        // The store is trusted, but the grant is enforced here too.
        if let Some(allowed) = &allowed {
            rows.retain(|r| allowed.contains(&r.account));
        }
        rows.truncate(q.cap());
        let show = self.show_labels();
        for r in &mut rows {
            mask(&mut r.account_label, show);
        }
        Ok(rows)
    }

    /// Fills, newest first.
    pub async fn fills(&self, mut q: FillQuery) -> Result<Vec<FillRecord>> {
        let allowed = self.narrow(&mut q.accounts)?;
        q.limit = Some(q.cap() as u32);
        let mut rows = self.store()?.fills(&q).await?;
        if let Some(allowed) = &allowed {
            rows.retain(|r| allowed.contains(&r.account));
        }
        rows.truncate(q.cap());
        let show = self.show_labels();
        for r in &mut rows {
            mask(&mut r.account_label, show);
        }
        Ok(rows)
    }

    /// Funding and other income rows, newest first.
    pub async fn income(&self, mut q: TradeQuery) -> Result<Vec<IncomeRecord>> {
        let allowed = self.narrow(&mut q.accounts)?;
        q.limit = Some(q.cap() as u32);
        let mut rows = self.store()?.income(&q).await?;
        if let Some(allowed) = &allowed {
            rows.retain(|r| allowed.contains(&r.account));
        }
        rows.truncate(q.cap());
        Ok(rows)
    }

    /// Closed trips with every stored field, oldest open first: `(account, trip JSON)`. No labels in them.
    pub async fn trips_json(&self, mut q: TradeQuery) -> Result<Vec<(i64, serde_json::Value)>> {
        let allowed = self.narrow(&mut q.accounts)?;
        q.limit = Some(q.cap() as u32);
        let mut rows = self.store()?.trips_json(&q).await?;
        if let Some(allowed) = &allowed {
            rows.retain(|r| allowed.contains(&r.0));
        }
        let cap = q.cap();
        if rows.len() > cap {
            rows.drain(..rows.len() - cap);
        }
        Ok(rows)
    }

    /// Open positions.
    pub async fn live(&self, mut accounts: Vec<i64>) -> Result<Vec<LivePosition>> {
        let allowed = self.narrow(&mut accounts)?;
        let mut rows = self.store()?.live(&accounts).await?;
        if let Some(allowed) = &allowed {
            rows.retain(|r| allowed.contains(&r.account));
        }
        let show = self.show_labels();
        for r in &mut rows {
            mask(&mut r.account_label, show);
        }
        Ok(rows)
    }
}

/// A plugin's read access to the account list (`read:accounts`; labels need `read:accounts.labels`).
#[derive(Clone)]
pub struct Accounts {
    ctx: Ctx,
}

impl Accounts {
    pub(crate) fn new(ctx: Ctx) -> Accounts {
        Accounts { ctx }
    }

    pub async fn list(&self) -> Result<Vec<AccountInfo>> {
        let g = self.ctx.grants();
        if !g.allows_read("accounts", None) && !g.allows_read("accounts.labels", None) {
            return Err(self.ctx.deny("read:accounts"));
        }
        let store = self
            .ctx
            .kernel()?
            .accounts
            .clone()
            .ok_or_else(|| KernelError::Unavailable("no account store".into()))?;
        let mut rows = store.accounts().await?;
        let show = g.allows_read("accounts.labels", None);
        for r in &mut rows {
            mask(&mut r.label, show);
        }
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_matching_and_cap() {
        let q = TradeQuery {
            accounts: vec![1],
            base: Some("btc".into()),
            from_ms: Some(10),
            to_ms: Some(20),
            limit: Some(50_000),
            ..Default::default()
        };
        assert!(q.matches(1, "BTC-USDT-SWAP", "BTC", Some(Dir::Long), 10));
        assert!(!q.matches(2, "BTC-USDT-SWAP", "BTC", None, 10));
        assert!(!q.matches(1, "BTC-USDT-SWAP", "BTC", None, 20));
        assert!(!q.matches(1, "ETHUSDT", "ETH", None, 15));
        assert_eq!(q.cap(), MAX_ROWS as usize);
        assert_eq!(TradeQuery::default().cap(), MAX_ROWS as usize);
    }

    #[test]
    fn scopes() {
        let g = crate::Grants::parse(&["read:trades{accounts=[3,4]}"]).unwrap();
        assert_eq!(trade_scope(&g), Some(Some(vec!["3".into(), "4".into()])));
        let g = crate::Grants::parse(&["read:trades"]).unwrap();
        assert_eq!(trade_scope(&g), Some(None));
        let g = crate::Grants::parse(&["read:notes"]).unwrap();
        assert_eq!(trade_scope(&g), None);
    }
}
