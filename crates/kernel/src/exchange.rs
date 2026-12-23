//! The `ExchangeAdapter` service (RFC 0001 §7, kind `exchange`) and the wire types it speaks.
//!
//! `exchange.*` plugins provide one adapter each, named after the exchange (`okx`, `binance`, `bybit`, `gate`,
//! `hyperliquid`, `bitget`, `deribit`, `coinbase`, `kraken`, `tastytrade`). The live monitor and `sync.history` find the adapter for an account by its `exchange`
//! column. An adapter reads only: there is no order API, here or anywhere in the kernel.
//!
//! Adapters never hold an API secret. They sign through the vault (`secrets:sign:exchange`) with
//! `SecretRef::exchange(account, "secret")`, read the public API key with [`crate::VaultHandle::exchange_key`],
//! and let the kernel attach the OKX or Bitget passphrase (`SecretRef::exchange(account, "passphrase")`) to HTTPS
//! requests and WebSocket login frames.
//!
//! The types are plain serde types. Their JSON shapes are the same as the app's own (`sealpilot_core`), so a
//! value converts either way through JSON; no other workspace crate is needed to read them.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::error::Result;
use crate::events::{Dir, Side};
use crate::services::Service;

/// An exchange account, as an adapter needs it. Keys are not part of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExchangeAccount {
    pub id: i64,
    /// `okx`, `binance`, `bybit`, `gate`, `hyperliquid`, `bitget`, `deribit`, `coinbase`, `kraken`, `tastytrade`.
    pub exchange: String,
    /// The account kind found when the key was checked: `okx`, `binance_pm`, `binance_um`, `binance_spot`,
    /// `bybit`, `gate`, `hyperliquid`, `bitget` (classic), `bitget_uta` (unified trading account), `deribit`, `coinbase`, `kraken`,
    /// `tastytrade`, `tastytrade_sandbox`.
    pub kind: String,
}

/// One reason a key is not acceptable, as a code the app translates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyIssue {
    /// A stable code (`can_trade`, `extra_permissions`, …: `sealpilot_exchange::ProblemCode`). Empty when the
    /// adapter gave only text (an adapter that predates codes, or a result stored before them).
    #[serde(default)]
    pub code: String,
    /// The exchange (`okx`, `binance`, …) whose advice applies.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub venue: String,
    /// The exchange's own words (flags, scopes, an answer), shown as is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// In English: logs, alerts, and the fallback for a code the reader does not know.
    pub text: String,
}

impl KeyIssue {
    /// A problem known only as text.
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            code: String::new(),
            venue: String::new(),
            detail: None,
            text: text.into(),
        }
    }
}

/// The result of checking a key before it is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyCheck {
    /// The key can read and can do nothing else.
    pub read_only: bool,
    /// Why the key is not acceptable (empty when `read_only`), in English.
    pub problems: Vec<String>,
    /// The same problems with their codes, in the same order. An adapter may leave it empty: `problems` is then
    /// shown as text.
    #[serde(default)]
    pub issues: Vec<KeyIssue>,
    pub account_kind: String,
    /// Bound to IP addresses on the exchange side; `None` when unknown.
    pub ip_restricted: Option<bool>,
}

/// An open position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExPosition {
    pub account: i64,
    pub inst: String,
    pub base: String,
    pub dir: Dir,
    /// Base-asset quantity.
    pub qty: f64,
    pub entry: f64,
    pub mark: f64,
    pub upl: f64,
    pub notional: f64,
    /// When the exchange says the position opened, if it does.
    pub opened_ms: Option<i64>,
    pub leverage: Option<f64>,
    pub liq_px: Option<f64>,
}

/// A stop order on the losing side of a position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExStop {
    pub account: i64,
    pub inst: String,
    pub dir: Dir,
    pub trigger: f64,
    /// Share of the position it closes, 0..1.
    pub frac: f64,
}

/// An open order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExOrder {
    pub account: i64,
    pub inst: String,
    /// `buy` or `sell`.
    pub side: String,
    pub dir: Option<Dir>,
    pub px: f64,
    pub qty: f64,
    pub kind: String,
    pub reduce_only: bool,
    pub id: String,
}

/// Positions, stops and open orders of one account.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AccountView {
    pub positions: Vec<ExPosition>,
    pub stops: Vec<ExStop>,
    pub orders: Vec<ExOrder>,
}

/// The exchange's result for a closed position.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CloseResult {
    pub pnl: f64,
    pub liquidated: bool,
}

/// An order update from an account's private stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderUpdate {
    pub ts: i64,
    pub inst: String,
    /// `buy` or `sell`.
    pub side: String,
    /// `new`, `partial`, `filled`, `canceled`, `other`.
    pub status: String,
    pub kind: String,
    pub px: f64,
    pub qty: f64,
    pub filled: f64,
    pub avg: f64,
    pub reduce_only: bool,
    pub pnl: f64,
    pub liquidation: bool,
    pub id: String,
}

/// A public mark price update from an exchange's market-data stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkPrice {
    pub inst: String,
    pub mark: f64,
}

/// A position snapshot/update from an account's private WebSocket stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PositionUpdate {
    pub inst: String,
    /// `Some(Long|Short)` when known; `None` for a one-way close.
    pub dir: Option<Dir>,
    /// True in one-way mode (opening clears opposite side; closing clears matching `(account, inst)`).
    pub one_way: bool,
    /// Base-asset quantity; `0.0` means closed.
    pub qty: f64,
    pub entry: f64,
    /// `0.0` if the exchange message omits mark price (e.g. Binance `ACCOUNT_UPDATE`).
    pub mark: f64,
    pub upl: f64,
    /// `0.0` if absent (derived as `qty * mark`).
    pub notional: f64,
    pub opened_ms: Option<i64>,
}

/// One event from an account's private stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    Order(OrderUpdate),
    /// A live position changed (open, size/entry update, close, or mark update).
    Position(PositionUpdate),
    /// A stop or take-profit order changed.
    AlgoChanged,
    /// The exchange warns that a position is near liquidation.
    NearLiquidation {
        inst: String,
        mark: f64,
        liq: f64,
    },
    /// Account risk level (Binance Portfolio Margin: `MARGIN_CALL`, `REDUCE_ONLY`, …).
    RiskLevel {
        level: String,
    },
    /// Balances or positions changed.
    AccountChanged,
}

/// `both`, `long` or `short` (hedge mode sides).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PosSide {
    Both,
    Long,
    Short,
}

/// One execution from the history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistFill {
    pub inst: String,
    pub ts: i64,
    pub side: Side,
    pub pos_side: PosSide,
    pub px: f64,
    pub qty: f64,
    /// Signed fee, USD (a cost is negative).
    pub fee: f64,
    /// Realized PnL the exchange reports for this fill, USD.
    pub realized: f64,
    pub maker: bool,
    pub trade_id: String,
    pub order_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncomeKind {
    Funding,
    /// Insurance-fund clearance fee charged on liquidation.
    LiquidationFee,
    Other,
}

/// A funding payment or other income row, with the exchange's id for de-duplication.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistIncome {
    pub ts: i64,
    pub kind: IncomeKind,
    pub inst: String,
    pub amount: f64,
    pub tx_id: String,
}

/// What the store already has for an account, so a history download asks only for what is new.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryCursor {
    pub now_ms: i64,
    /// Close time of the newest trip the exchange reported (sources `okx`, `gate`, `bitget`).
    pub last_closed_ms: Option<i64>,
    /// Newest fill.
    pub last_fill_ms: Option<i64>,
    /// Newest fill per instrument.
    pub last_fill_by_inst: BTreeMap<String, i64>,
    /// Newest funding row.
    pub last_funding_ms: Option<i64>,
    /// Where the previous income download stopped (Binance, Bybit, Bitget unified accounts, Deribit).
    pub income_cursor: Option<i64>,
}

/// New history of one account.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryBatch {
    pub fills: Vec<HistFill>,
    pub income: Vec<HistIncome>,
    /// Trips as the exchange reports them (OKX positions history, Gate position closes, Bitget closed positions), in the app's trip
    /// JSON (`sealpilot_core::Trip`, a superset of [`crate::events::Trip`] with fill facts); they replace
    /// stored trips with the same key. Empty for fill-based accounts.
    pub trips: Vec<serde_json::Value>,
    /// The trips table source of this account: `okx`, `gate`, `bitget`, or `fills` (rebuilt from every stored fill and
    /// income row).
    pub source: String,
    /// The next `income_cursor`, when it moves.
    pub income_cursor: Option<i64>,
}

/// Public candles around a trade (market data, no keys), for the trade chart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candles {
    /// The source exchange (`binance`, `okx`, `bitget`, `deribit`, `coinbase`, `kraken`).
    pub source: String,
    /// The instrument as the source names it.
    pub inst: String,
    pub bar_ms: i64,
    /// `[open time ms, open, high, low, close, volume]`, oldest first.
    pub rows: Vec<[f64; 6]>,
}

/// Why an adapter call failed. Carried inside `anyhow::Error`; find it with `downcast_ref`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AdapterError {
    #[error("network: {0}")]
    Network(String),
    #[error("the exchange refused the request: {0}")]
    Refused(String),
    #[error("this server's location is blocked by the exchange")]
    Restricted,
    #[error("missing field: {0}")]
    Missing(String),
    #[error("{0} is not supported by this exchange")]
    Unsupported(String),
}

fn unsupported<T>(what: &str) -> Result<T> {
    Err(AdapterError::Unsupported(what.into()).into())
}

/// A read-only exchange client (kind `exchange`, provided by `exchange.*` plugins, named after the exchange).
#[async_trait]
pub trait ExchangeAdapter: Send + Sync + 'static {
    /// `okx`, `binance`, …: the `exchange` column of the accounts it reads.
    fn exchange(&self) -> &str;

    /// Checks that the account's stored key is read-only and finds the account kind.
    async fn check_key(&self, a: &ExchangeAccount) -> Result<KeyCheck>;

    /// Open positions, stops and orders.
    async fn view(&self, a: &ExchangeAccount) -> Result<AccountView>;

    /// Realized result (trades, fees, funding) since `start_ms`, USD.
    async fn realized_since(&self, a: &ExchangeAccount, start_ms: i64, now_ms: i64) -> Result<f64>;

    /// The result of a position that closed, once the exchange reports it.
    async fn close_result(
        &self,
        a: &ExchangeAccount,
        inst: &str,
        dir: Dir,
        opened_ms: i64,
        now_ms: i64,
    ) -> Result<Option<CloseResult>>;

    /// Total equity, USD, where the exchange reports one.
    async fn equity(&self, a: &ExchangeAccount) -> Result<Option<f64>> {
        let _ = a;
        Ok(None)
    }

    /// How many private stream connections the account needs (0: none).
    fn streams(&self, a: &ExchangeAccount) -> usize;

    /// Runs private stream connection `index` until it drops (`Ok`) or fails. The caller reconnects.
    async fn stream(
        &self,
        a: &ExchangeAccount,
        index: usize,
        tx: mpsc::Sender<StreamEvent>,
    ) -> Result<()>;

    /// History newer than `cursor`.
    async fn history(&self, a: &ExchangeAccount, cursor: &HistoryCursor) -> Result<HistoryBatch>;

    /// Asks the exchange to prepare a history file (`trade` or `income`) for `start_ms..=end_ms`; returns its
    /// download id. Binance only.
    async fn history_file_request(
        &self,
        a: &ExchangeAccount,
        kind: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<String> {
        let _ = (a, kind, start_ms, end_ms);
        unsupported("history files")
    }

    /// The file's history rows once it is ready (`None`: not yet).
    async fn history_file(
        &self,
        a: &ExchangeAccount,
        kind: &str,
        download_id: &str,
    ) -> Result<Option<HistoryBatch>> {
        let _ = (a, kind, download_id);
        unsupported("history files")
    }

    /// Public candles of `inst` (`base` coin) around `from_ms..to_ms`, for a trade on `venue`. Binance answers
    /// for its own instruments; OKX answers for any venue from its perpetuals (the trade chart falls back to it).
    async fn candles(
        &self,
        venue: &str,
        inst: &str,
        base: &str,
        from_ms: i64,
        to_ms: i64,
        now_ms: i64,
    ) -> Result<Candles> {
        let _ = (venue, inst, base, from_ms, to_ms, now_ms);
        unsupported("candles")
    }

    /// Streams public mark prices for `insts` (market data only, no keys) until dropped or error.
    async fn mark_stream(&self, insts: Vec<String>, tx: mpsc::Sender<MarkPrice>) -> Result<()> {
        let _ = (insts, tx);
        unsupported("mark_stream")
    }

    /// Reads a history file the owner exported from the exchange's website.
    fn parse_history_file(&self, name: &str, bytes: &[u8]) -> Result<HistoryBatch> {
        let _ = (name, bytes);
        unsupported("history file import")
    }
}

impl Service for dyn ExchangeAdapter {
    const NAME: &'static str = "exchange";
}

/// The history sync (kind `history.sync`, provided by `sync.history`).
#[async_trait]
pub trait HistorySync: Send + Sync + 'static {
    /// Downloads the account's new history now and waits for it. If a sync of the account is running, waits
    /// for that one and then runs again.
    async fn sync_now(&self, account: i64) -> Result<()>;
    /// Starts a sync in the background unless one is running. False when one was running.
    fn spawn_sync(&self, account: i64) -> bool;
    /// Is a sync (`.0`) or a full history download (`.1`) running for the account?
    fn running(&self, account: i64) -> (bool, bool);

    /// Starts the full history download in the background (Binance futures: yearly history files, walking
    /// back until a year has no fills) unless one is running. False when one was running.
    fn spawn_full_history(&self, account: i64) -> Result<bool> {
        let _ = account;
        unsupported("history downloads")
    }

    /// The account's history download jobs, newest first.
    async fn jobs(&self, account: i64) -> Result<Vec<crate::trade_write::HistoryJob>> {
        let _ = account;
        Ok(Vec::new())
    }

    /// Stores history the owner imported (parsed by the adapter) and rebuilds the account's trips. Returns
    /// the numbers of new fills and income rows.
    async fn import(&self, account: i64, batch: HistoryBatch) -> Result<(usize, usize)> {
        let _ = (account, batch);
        unsupported("history import")
    }
}

impl Service for dyn HistorySync {
    const NAME: &'static str = "history.sync";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_event_json() {
        let e = StreamEvent::RiskLevel {
            level: "MARGIN_CALL".into(),
        };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"type": "risk_level", "level": "MARGIN_CALL"})
        );
        let back: StreamEvent = serde_json::from_value(v).unwrap();
        assert_eq!(back, e);
        let err: anyhow::Error = AdapterError::Restricted.into();
        assert_eq!(
            err.downcast_ref::<AdapterError>(),
            Some(&AdapterError::Restricted)
        );
    }
}
