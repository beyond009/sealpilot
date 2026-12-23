//! Kraken Futures (Derivatives API): multi-collateral perpetuals (`PF_…`) and fixed-maturity futures (`FF_…`).
//! GET requests only. Sizes of these markets are in the base coin.
//!
//! Signing (docs.kraken.com, "Derivatives REST" / "Authentication"): `Authent` is
//! base64(HMAC-SHA-512(base64-decode(secret), SHA-256(postData + Nonce + endpointPath))), where `postData` is the
//! URL-encoded query of a GET and `endpointPath` is the URL path without its `/derivatives` prefix (as Kraken's
//! own Go SDK does). The SHA-256 is taken here; the HMAC is the vault's (`Keys::hmac_sha512_b64key`), so the
//! secret never reaches this crate. The WebSocket challenge is signed the same way over SHA-256(challenge).
//!
//! The legacy inverse markets (`PI_`, `FI_`), which the docs list as settled, are not supported.

use crate::candles::{window, Candles};
use crate::history::{int, num, text};
use crate::live::{AccountView, CloseResult};
use crate::stream::{Event, OrderEvent, StreamError};
use crate::{
    encode_query, Client, ExchangeError, HttpRequest, KeyCheck, KeyProblem, Keys, ProblemCode,
    WsFrame,
};
use base64::Engine;
use sealpilot_core::live::{Order, Position, Stop};
use sealpilot_core::trips::base_of;
use sealpilot_core::{Dir, Fill, Income, IncomeKind, PosSide, Side};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{timeout, Instant};

mod uws;
pub use uws::*;

/// The Derivatives WebSocket, served until 1 March 2027 ([`LEGACY_WS_END_MS`]); then [`KRAKEN_UWS`].
pub const KRAKEN_WS: &str = "wss://futures.kraken.com/ws/v1";
const V3: &str = "/derivatives/api/v3";
const HISTORY: &str = "/api/history/v3";
/// The API key check (Kraken Futures auth service, `checkV3ApiKey`).
pub const KEY_CHECK_PATH: &str = "/api/auth/v1/api-keys/v3/check";
/// Kraken closes a connection that sends nothing for 60 s; ping well inside that.
const PING_EVERY: Duration = Duration::from_secs(30);

/// Account-log entries that are trading results (the rest are deposits, transfers, conversions, …).
const RESULT_INFOS: &[&str] = &[
    "futures trade",
    "futures liquidation",
    "futures partial liquidation",
    "futures assignment",
    "futures assignor",
    "futures assignee",
    "futures_unwind",
    "futures unwind bankrupt",
    "futures unwind counterparty",
    "covered liquidation",
    "funding rate change",
    "settlement",
];

static NONCE: AtomicI64 = AtomicI64::new(0);

/// A nonce that only grows: milliseconds, bumped when two requests share one.
fn nonce() -> String {
    let now = chrono::Utc::now().timestamp_millis();
    let mut last = NONCE.load(Ordering::Relaxed);
    loop {
        let next = now.max(last + 1);
        match NONCE.compare_exchange(last, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next.to_string(),
            Err(v) => last = v,
        }
    }
}

/// The `endpointPath` of a request path: without the `/derivatives` prefix.
pub fn kraken_endpoint_path(path: &str) -> &str {
    path.strip_prefix("/derivatives").unwrap_or(path)
}

/// SHA-256(postData + Nonce + endpointPath): the message the vault's HMAC signs.
pub fn kraken_digest(post_data: &str, nonce: &str, path: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(post_data.as_bytes());
    h.update(nonce.as_bytes());
    h.update(kraken_endpoint_path(path).as_bytes());
    h.finalize().into()
}

/// The URL-encoded query of a GET, keys sorted (what `postData` is for a GET).
pub fn kraken_query(q: &[(&str, String)]) -> String {
    let mut q = q.to_vec();
    q.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(&b.1)));
    encode_query(&q)
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn ms_of(s: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

fn opt(v: &Value, k: &str) -> Option<f64> {
    match v.get(k) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.parse().ok(),
        _ => None,
    }
}

/// Kraken's own symbol case ("PF_XBTUSD"); the account log writes contracts in lower case.
pub fn kraken_inst(s: &str) -> String {
    s.to_ascii_uppercase()
}

/// The key check (`/api-keys/v3/check`): General API must be "Read Only" and Withdrawal API "No Access".
pub fn kraken_key_check(v: &Value) -> KeyCheck {
    let perms = v.get("permissions").cloned().unwrap_or(Value::Null);
    let general = text(&perms, "general");
    let transfer = text(&perms, "transfer");
    let mut problems = Vec::new();
    match general.as_str() {
        "READ_ONLY" => {}
        "FULL_ACCESS" => problems.push(KeyProblem::with(
            "kraken",
            ProblemCode::CanTrade,
            "General API: Full Access",
        )),
        "NO_ACCESS" => problems.push(KeyProblem::with(
            "kraken",
            ProblemCode::CannotRead,
            "General API: No Access",
        )),
        "" => problems.push(KeyProblem::new("kraken", ProblemCode::GeneralUnknown)),
        other => problems.push(KeyProblem::with(
            "kraken",
            ProblemCode::GeneralUnknown,
            other,
        )),
    }
    match transfer.as_str() {
        "NO_ACCESS" => {}
        "" => problems.push(KeyProblem::new("kraken", ProblemCode::WithdrawalUnknown)),
        other => problems.push(KeyProblem::with(
            "kraken",
            ProblemCode::CanWithdraw,
            format!("Withdrawal API: {other}"),
        )),
    }
    let blocks = v
        .get("allowedCidrBlocks")
        .and_then(Value::as_array)
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    let block = v
        .get("allowedCidrBlock")
        .is_some_and(|b| !b.is_null() && b.as_str() != Some(""));
    KeyCheck {
        read_only: problems.is_empty(),
        problems,
        account_kind: "kraken".into(),
        ip_restricted: Some(blocks || block),
    }
}

/// Mark prices from `/tickers`.
pub fn kraken_marks(tickers: &Value) -> HashMap<String, f64> {
    tickers
        .get("tickers")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|t| num(t, "markPrice") > 0.0)
                .map(|t| (kraken_inst(&text(t, "symbol")), num(t, "markPrice")))
                .collect()
        })
        .unwrap_or_default()
}

pub fn kraken_positions(
    list: &[Value],
    marks: &HashMap<String, f64>,
    account: i64,
) -> Vec<Position> {
    list.iter()
        .filter(|p| num(p, "size") != 0.0)
        .map(|p| {
            let inst = kraken_inst(&text(p, "symbol"));
            let dir = if text(p, "side") == "short" {
                Dir::Short
            } else {
                Dir::Long
            };
            let qty = num(p, "size").abs();
            let entry = num(p, "price");
            let mark = marks.get(&inst).copied().unwrap_or(entry);
            let sign = if dir == Dir::Long { 1.0 } else { -1.0 };
            let upl = opt(p, "unrealizedPnl").unwrap_or((mark - entry) * qty * sign);
            let opened = ms_of(&text(p, "fillTime"));
            Position {
                account,
                base: base_of(&inst),
                inst,
                dir,
                qty,
                entry,
                mark,
                upl,
                notional: qty * mark,
                opened_ms: (opened > 0).then_some(opened),
                leverage: None,
                liq_px: None,
            }
        })
        .collect()
}

fn order_kind(t: &str) -> &'static str {
    match t {
        "lmt" | "limit" => "limit",
        "stop" | "stp" => "stop",
        "take_profit" => "take_profit",
        "trailing_stop" => "trailing_stop",
        "mkt" | "market" => "market",
        _ => "other",
    }
}

pub fn kraken_orders(list: &[Value], account: i64) -> Vec<Order> {
    list.iter()
        .map(|o| {
            let kind = order_kind(&text(o, "orderType"));
            let px = match opt(o, "limitPrice") {
                Some(p) if p > 0.0 => p,
                _ => num(o, "stopPrice"),
            };
            Order {
                account,
                inst: kraken_inst(&text(o, "symbol")),
                side: if text(o, "side") == "sell" {
                    "sell"
                } else {
                    "buy"
                }
                .into(),
                dir: None,
                px,
                qty: num(o, "unfilledSize"),
                kind: kind.into(),
                reduce_only: o
                    .get("reduceOnly")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                id: text(o, "order_id"),
            }
        })
        .collect()
}

/// Stop orders that close part or all of a position on its losing side.
pub fn kraken_stops(orders: &[Value], positions: &[Position], account: i64) -> Vec<Stop> {
    let mut out = Vec::new();
    for o in orders {
        if order_kind(&text(o, "orderType")) != "stop" {
            continue;
        }
        let inst = kraken_inst(&text(o, "symbol"));
        // A sell closes a long, a buy closes a short.
        let dir = if text(o, "side") == "sell" {
            Dir::Long
        } else {
            Dir::Short
        };
        let Some(p) = positions.iter().find(|p| p.inst == inst && p.dir == dir) else {
            continue;
        };
        let trigger = num(o, "stopPrice");
        let losing = match dir {
            Dir::Long => trigger > 0.0 && trigger < p.mark,
            Dir::Short => trigger > p.mark,
        };
        if !losing || p.qty <= 0.0 {
            continue;
        }
        out.push(Stop {
            account,
            inst,
            dir,
            trigger,
            frac: (num(o, "unfilledSize") / p.qty).min(1.0),
        });
    }
    out
}

fn is_usd(asset: &str) -> bool {
    matches!(
        asset.to_ascii_lowercase().as_str(),
        "usd" | "usdt" | "usdc" | "zusd"
    )
}

/// USD per unit of an account-log amount. Multi-collateral markets (`pf_`, `ff_`) settle in dollars; an entry
/// in a coin (the legacy inverse margin accounts) is valued at its trade or mark price, or not at all.
fn usd_factor(e: &Value) -> f64 {
    let price = || {
        opt(e, "trade_price")
            .or_else(|| opt(e, "mark_price"))
            .filter(|p| *p > 0.0)
            .unwrap_or(0.0)
    };
    let coll = text(e, "collateral");
    if !coll.is_empty() {
        return if is_usd(&coll) { 1.0 } else { price() };
    }
    let a = text(e, "asset").to_ascii_lowercase();
    if is_usd(&a) || a.starts_with("pf_") || a.starts_with("ff_") {
        1.0
    } else {
        price()
    }
}

/// The contract of an entry: `contract`, or the asset when it is a contract (a position booking).
fn contract_of(e: &Value) -> String {
    match text(e, "contract") {
        c if !c.is_empty() => kraken_inst(&c),
        _ => {
            let a = text(e, "asset");
            if a.contains('_') {
                kraken_inst(&a)
            } else {
                String::new()
            }
        }
    }
}

fn is_result(e: &Value) -> bool {
    RESULT_INFOS.contains(&text(e, "info").as_str())
}

/// Trade result, fees, funding and liquidation fee of one account-log entry, USD (a cost is negative).
pub fn kraken_log_result(e: &Value) -> f64 {
    if !is_result(e) {
        return 0.0;
    }
    (num(e, "realized_pnl") - num(e, "fee") + num(e, "realized_funding")
        - num(e, "liquidation_fee"))
        * usd_factor(e)
}

/// The result of a position closed since `since_ms`: the account-log entries of the contract, once one leaves
/// the position flat.
pub fn kraken_close_of(log: &[Value], inst: &str, since_ms: i64) -> Option<CloseResult> {
    let rows: Vec<&Value> = log
        .iter()
        .filter(|e| is_result(e) && contract_of(e) == inst && ms_of(&text(e, "date")) >= since_ms)
        .collect();
    let flat = rows.iter().any(|e| {
        text(e, "info") != "funding rate change"
            && kraken_inst(&text(e, "asset")) == inst
            && num(e, "new_balance").abs() < 1e-12
    });
    if !flat {
        return None;
    }
    Some(CloseResult {
        pnl: rows.iter().map(|e| kraken_log_result(e)).sum(),
        liquidated: rows.iter().any(|e| {
            let i = text(e, "info");
            i.contains("liquidation") || i.contains("assignor") || i.contains("unwind")
        }),
    })
}

/// A fill from the history API's `/executions`.
pub fn kraken_fill(el: &Value) -> Option<Fill> {
    let x = el.pointer("/event/execution/execution")?;
    let o = x.get("order")?;
    let side = match text(o, "direction").as_str() {
        "Buy" => Side::Buy,
        "Sell" => Side::Sell,
        _ => return None,
    };
    let od = x.get("orderData").cloned().unwrap_or(Value::Null);
    let ts = match int(x, "timestamp") {
        0 => int(el, "timestamp"),
        t => t,
    };
    let id = match text(x, "uid") {
        s if s.is_empty() => text(el, "uid"),
        s => s,
    };
    Some(Fill {
        inst: kraken_inst(&text(o, "tradeable")),
        ts,
        side,
        pos_side: PosSide::Both,
        px: num(x, "price"),
        qty: num(x, "quantity").abs(),
        // The history API reports the fee paid (a rebate is negative); the journal keeps costs negative.
        fee: -num(&od, "fee"),
        realized: num(&od, "realizedPnl"),
        // Only post-only orders are known to rest on the book; other limit orders may have been either.
        maker: text(o, "orderType") == "Post",
        trade_id: id,
        order_id: text(o, "uid"),
    })
}

/// Funding and liquidation fees from account-log entries, with the booking id for de-duplication.
pub fn kraken_income(log: &[Value]) -> Vec<(Income, String)> {
    let mut out = Vec::new();
    for e in log {
        if !is_result(e) {
            continue;
        }
        let ts = ms_of(&text(e, "date"));
        let inst = contract_of(e);
        let k = usd_factor(e);
        let uid = text(e, "booking_uid");
        let funding = num(e, "realized_funding");
        if funding != 0.0 {
            out.push((
                Income {
                    ts,
                    kind: IncomeKind::Funding,
                    inst: inst.clone(),
                    amount: funding * k,
                },
                format!("{uid}:funding"),
            ));
        }
        let liq = num(e, "liquidation_fee");
        if liq != 0.0 {
            out.push((
                Income {
                    ts,
                    kind: IncomeKind::LiquidationFee,
                    inst,
                    amount: -liq * k,
                },
                format!("{uid}:liquidation"),
            ));
        }
    }
    out
}

/// Kraken chart resolutions and their length.
const RESOLUTIONS: &[(i64, &str)] = &[
    (60_000, "1m"),
    (300_000, "5m"),
    (900_000, "15m"),
    (1_800_000, "30m"),
    (3_600_000, "1h"),
    (14_400_000, "4h"),
    (43_200_000, "12h"),
    (86_400_000, "1d"),
    (604_800_000, "1w"),
];

/// Rows of a charts-API answer: `[time ms, open, high, low, close, volume]`.
pub fn kraken_candle_rows(v: &Value) -> Vec<[f64; 6]> {
    v.get("candles")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|c| {
                    [
                        int(c, "time") as f64,
                        num(c, "open"),
                        num(c, "high"),
                        num(c, "low"),
                        num(c, "close"),
                        num(c, "volume"),
                    ]
                })
                .collect()
        })
        .unwrap_or_default()
}

impl Client {
    async fn kraken_send(
        &self,
        c: &dyn Keys,
        path: &str,
        q: &[(&str, String)],
    ) -> Result<Value, ExchangeError> {
        let qs = kraken_query(q);
        let n = nonce();
        let authent = b64(&c.hmac_sha512_b64key(&kraken_digest(&qs, &n, path)).await?);
        let url = if qs.is_empty() {
            format!("{}{path}", self.kraken_base)
        } else {
            format!("{}{path}?{qs}", self.kraken_base)
        };
        let req = HttpRequest::get(url)
            .header("APIKey", c.key())
            .header("Nonce", n)
            .header("Authent", authent)
            .header("Accept", "application/json");
        let r = self.transport.send(req, Some(c)).await?;
        if r.status == 451 {
            return Err(ExchangeError::Restricted);
        }
        let v: Value = serde_json::from_slice(&r.body)
            .map_err(|_| ExchangeError::Refused(format!("Kraken HTTP {}", r.status)))?;
        if text(&v, "result") == "error" || !r.is_success() {
            let msg = [
                text(&v, "error"),
                text(&v, "message"),
                text(&v, "errorMessage"),
            ]
            .into_iter()
            .find(|m| !m.is_empty())
            .unwrap_or_else(|| format!("HTTP {}", r.status));
            return Err(ExchangeError::Refused(format!("Kraken {msg}")));
        }
        Ok(v)
    }

    /// A signed GET of the Derivatives API (`/derivatives/api/v3…`).
    pub async fn kraken_get(
        &self,
        c: &dyn Keys,
        path: &str,
        q: &[(&str, String)],
    ) -> Result<Value, ExchangeError> {
        self.kraken_send(c, &format!("{V3}{path}"), q).await
    }

    async fn kraken_public(&self, path: &str) -> Result<Value, ExchangeError> {
        self.public_get(&format!("{}{path}", self.kraken_base))
            .await
    }

    pub async fn kraken_check(&self, c: &dyn Keys) -> Result<KeyCheck, ExchangeError> {
        let v = self.kraken_send(c, KEY_CHECK_PATH, &[]).await?;
        Ok(kraken_key_check(&v))
    }

    pub async fn kraken_view(
        &self,
        c: &dyn Keys,
        account: i64,
    ) -> Result<AccountView, ExchangeError> {
        let (pos, open) = tokio::try_join!(
            self.kraken_get(c, "/openpositions", &[]),
            self.kraken_get(c, "/openorders", &[]),
        )?;
        let list = pos
            .get("openPositions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let marks = if list.is_empty() {
            HashMap::new()
        } else {
            kraken_marks(&self.kraken_public(&format!("{V3}/tickers")).await?)
        };
        let positions = kraken_positions(&list, &marks, account);
        let orders = open
            .get("openOrders")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(AccountView {
            stops: kraken_stops(&orders, &positions, account),
            orders: kraken_orders(&orders, account),
            positions,
        })
    }

    /// Portfolio value of the multi-collateral wallet, USD.
    pub async fn kraken_equity(&self, c: &dyn Keys) -> Result<Option<f64>, ExchangeError> {
        let v = self.kraken_get(c, "/accounts", &[]).await?;
        Ok(v.pointer("/accounts/flex")
            .and_then(|f| opt(f, "portfolioValue")))
    }

    /// Account-log entries from `since_ms` on, oldest first (paged by entry id).
    pub async fn kraken_account_log(
        &self,
        c: &dyn Keys,
        since_ms: i64,
        max_pages: usize,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut out = Vec::new();
        let mut from: Option<i64> = None;
        for page in 0..max_pages {
            if page > 0 {
                crate::history::pause(120).await;
            }
            let mut q = vec![("sort", "asc".to_string()), ("count", "500".to_string())];
            match from {
                Some(f) => q.push(("from", f.to_string())),
                None => q.push(("since", since_ms.max(0).to_string())),
            }
            let v = self
                .kraken_send(c, &format!("{HISTORY}/account-log"), &q)
                .await?;
            let logs = v
                .get("logs")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let n = logs.len();
            let last = logs.iter().map(|e| int(e, "id")).max().unwrap_or(0);
            out.extend(logs);
            if n < 500 || last == 0 {
                break;
            }
            from = Some(last + 1);
        }
        Ok(out)
    }

    /// Executions from `since_ms` on, oldest first (paged with the continuation token).
    pub async fn kraken_executions(
        &self,
        c: &dyn Keys,
        since_ms: i64,
        max_pages: usize,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        for page in 0..max_pages {
            if page > 0 {
                crate::history::pause(120).await;
            }
            let mut q = vec![
                ("sort", "asc".to_string()),
                ("count", "1000".to_string()),
                ("since", since_ms.max(0).to_string()),
            ];
            if let Some(t) = &token {
                q.push(("continuation_token", t.clone()));
            }
            let v = self
                .kraken_send(c, &format!("{HISTORY}/executions"), &q)
                .await?;
            out.extend(
                v.get("elements")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
            );
            token = Some(text(&v, "continuationToken")).filter(|t| !t.is_empty());
            if token.is_none() {
                break;
            }
        }
        Ok(out)
    }

    pub async fn kraken_realized_since(
        &self,
        c: &dyn Keys,
        start_ms: i64,
    ) -> Result<f64, ExchangeError> {
        let log = self.kraken_account_log(c, start_ms, 20).await?;
        Ok(log.iter().map(kraken_log_result).sum())
    }

    pub async fn kraken_close_result(
        &self,
        c: &dyn Keys,
        inst: &str,
        opened_ms: i64,
    ) -> Result<Option<CloseResult>, ExchangeError> {
        let since = opened_ms - 60_000;
        let log = self.kraken_account_log(c, since, 10).await?;
        Ok(kraken_close_of(&log, inst, since))
    }

    /// Trade candles of a Kraken market around a trade (public charts API).
    pub async fn kraken_trade_candles(
        &self,
        inst: &str,
        from_ms: i64,
        to_ms: i64,
        now_ms: i64,
    ) -> Result<Candles, ExchangeError> {
        let ok = !inst.is_empty()
            && inst.len() <= 40
            && inst.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !ok || to_ms < from_ms {
            return Err(ExchangeError::Refused("bad instrument or range".into()));
        }
        let (_, start, end) = window(from_ms, to_ms, now_ms);
        let span = (to_ms - from_ms).max(60_000) * 100 / 45;
        let (bar, res) = RESOLUTIONS
            .iter()
            .copied()
            .find(|(b, _)| span / b <= 220)
            .unwrap_or(RESOLUTIONS[RESOLUTIONS.len() - 1]);
        let v = self
            .kraken_public(&format!(
                "/api/charts/v1/trade/{}/{res}?from={}&to={}",
                kraken_inst(inst),
                start / 1000,
                end / 1000
            ))
            .await?;
        Ok(Candles {
            source: "kraken".into(),
            inst: kraken_inst(inst),
            bar_ms: bar,
            rows: kraken_candle_rows(&v),
        })
    }
}

/// The open orders a stream connection knows, so a delta that carries only the order id can be described.
pub type OrderBook = HashMap<String, Value>;

fn order_event(o: &Value, status: &str) -> OrderEvent {
    let qty = num(o, "qty");
    OrderEvent {
        ts: int(o, "last_update_time").max(int(o, "time")),
        inst: kraken_inst(&text(o, "instrument")),
        side: if int(o, "direction") == 1 {
            "sell"
        } else {
            "buy"
        }
        .into(),
        status: status.into(),
        kind: order_kind(&text(o, "type")).into(),
        px: num(o, "limit_price"),
        qty,
        filled: if status == "filled" {
            qty
        } else {
            num(o, "filled")
        },
        avg: 0.0,
        reduce_only: o
            .get("reduce_only")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        pnl: 0.0,
        liquidation: false,
        id: text(o, "order_id"),
    }
}

fn status_of(reason: &str, is_cancel: bool) -> &'static str {
    match reason {
        "new_placed_order_by_user" | "limit_order_from_stop" => "new",
        "partial_fill" => "partial",
        "full_fill" => "filled",
        _ if is_cancel => "canceled",
        _ => "other",
    }
}

/// Events from one Derivatives WebSocket message.
pub fn kraken_events(m: &Value, book: &mut OrderBook) -> Vec<Event> {
    match text(m, "feed").as_str() {
        "open_orders_snapshot" => {
            book.clear();
            for o in m
                .get("orders")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                book.insert(text(o, "order_id"), o.clone());
            }
            Vec::new()
        }
        "open_orders" => {
            let is_cancel = m.get("is_cancel").and_then(Value::as_bool).unwrap_or(false);
            let reason = text(m, "reason");
            let order = match m.get("order") {
                Some(o) => {
                    let id = text(o, "order_id");
                    if is_cancel {
                        book.remove(&id);
                    } else {
                        book.insert(id, o.clone());
                    }
                    Some(o.clone())
                }
                None => book.remove(&text(m, "order_id")),
            };
            let Some(o) = order else {
                // An order the connection never saw: read the stops and orders again.
                return vec![Event::AlgoChanged];
            };
            let status = status_of(&reason, is_cancel);
            match order_kind(&text(&o, "type")) {
                "stop" | "take_profit" | "trailing_stop" if status != "filled" => {
                    vec![Event::AlgoChanged]
                }
                _ => vec![Event::Order(order_event(&o, status))],
            }
        }
        "fills" => {
            let mut out = Vec::new();
            let fills = m
                .get("fills")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for f in &fills {
                let t = text(f, "fill_type");
                if matches!(t.as_str(), "liquidation" | "assignor" | "unwindBankrupt") {
                    let qty = num(f, "qty");
                    let left = num(f, "remaining_order_qty");
                    out.push(Event::Order(OrderEvent {
                        ts: int(f, "time"),
                        inst: kraken_inst(&text(f, "instrument")),
                        side: if f.get("buy").and_then(Value::as_bool).unwrap_or(false) {
                            "buy"
                        } else {
                            "sell"
                        }
                        .into(),
                        status: if left > 0.0 { "partial" } else { "filled" }.into(),
                        kind: "liquidation".into(),
                        px: num(f, "price"),
                        qty: qty + left,
                        filled: qty,
                        avg: num(f, "price"),
                        reduce_only: true,
                        pnl: 0.0,
                        liquidation: true,
                        id: text(f, "order_id"),
                    }));
                }
            }
            if !fills.is_empty() {
                out.push(Event::AccountChanged);
            }
            out
        }
        _ => Vec::new(),
    }
}

/// The subscribe frame of a private feed.
pub fn kraken_subscribe(feed: &str, key: &str, challenge: &str, signed: &str) -> String {
    json!({"event": "subscribe", "feed": feed, "api_key": key, "original_challenge": challenge, "signed_challenge": signed})
        .to_string()
}

/// The signed challenge: base64(HMAC-SHA-512(base64-decode(secret), SHA-256(challenge))), HMAC by the vault.
pub async fn kraken_sign_challenge(c: &dyn Keys, challenge: &str) -> Result<String, ExchangeError> {
    let digest = Sha256::digest(challenge.as_bytes());
    Ok(b64(&c.hmac_sha512_b64key(&digest).await?))
}

/// One Kraken Futures connection: challenge, private feeds (open orders, fills), heartbeat. Returns when it
/// drops; the caller reconnects. From 1 March 2027 Kraken no longer serves it: an account without a
/// WebSocket key then has no stream (positions are still read every minute).
pub async fn kraken_stream(
    client: &Client,
    url: &str,
    c: &dyn Keys,
    tx: &mpsc::Sender<Event>,
) -> Result<(), StreamError> {
    if chrono::Utc::now().timestamp_millis() >= LEGACY_WS_END_MS {
        return Err(StreamError::Refused(
            "Kraken retired the Derivatives WebSocket on 1 March 2027; add the account again with a WebSocket key".into(),
        ));
    }
    let mut ws = timeout(Duration::from_secs(15), client.transport.ws(url))
        .await
        .map_err(|e| StreamError::Connect(e.to_string()))??;
    ws.send(json!({"event": "challenge", "api_key": c.key()}).to_string())
        .await?;
    let challenge = loop {
        let m = timeout(Duration::from_secs(15), ws.recv())
            .await
            .map_err(|_| StreamError::Connect("no challenge from Kraken".into()))?;
        match m {
            None => return Ok(()),
            Some(m) => match m? {
                WsFrame::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    match text(&v, "event").as_str() {
                        "challenge" => break text(&v, "message"),
                        "error" => {
                            return Err(StreamError::Refused(format!(
                                "Kraken stream: {}",
                                text(&v, "message")
                            )))
                        }
                        _ => {}
                    }
                }
                WsFrame::Ping(p) => ws.pong(p).await?,
                WsFrame::Close => return Ok(()),
                WsFrame::Other => {}
            },
        }
    };
    let signed = kraken_sign_challenge(c, &challenge).await?;
    for feed in ["open_orders", "fills"] {
        ws.send(kraken_subscribe(feed, c.key(), &challenge, &signed))
            .await?;
    }
    ws.send(json!({"event": "subscribe", "feed": "heartbeat"}).to_string())
        .await?;
    let mut book = OrderBook::new();
    let mut last_ping = Instant::now();
    loop {
        if last_ping.elapsed() >= PING_EVERY {
            ws.ping(Vec::new()).await?;
            last_ping = Instant::now();
        }
        match timeout(PING_EVERY, ws.recv()).await {
            Err(_) => continue,
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    let ev = text(&v, "event");
                    if ev == "error" || ev.ends_with("_failed") {
                        return Err(StreamError::Refused(format!(
                            "Kraken stream: {} {}",
                            ev,
                            text(&v, "message")
                        )));
                    }
                    for e in kraken_events(&v, &mut book) {
                        tx.send(e).await.map_err(|_| StreamError::Closed)?;
                    }
                }
                WsFrame::Ping(p) => ws.pong(p).await?,
                WsFrame::Close => return Ok(()),
                WsFrame::Other => {}
            },
        }
    }
}

#[cfg(test)]
mod tests;
