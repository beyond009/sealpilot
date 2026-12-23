//! Deribit, read-only: BTC/ETH perpetuals and dated futures (inverse, settled in the coin), USDC-settled linear
//! perpetuals, and options (shown in Live, kept out of the trade history).
//!
//! Every private REST request is signed with the `deri-hmac-sha256` scheme
//! (`timestamp \n nonce \n METHOD \n URI \n body \n`, HMAC-SHA256, hex), so the client secret never leaves the
//! vault and no access token is kept. The key check asks `public/auth` (grant `client_signature`, signed over
//! `timestamp \n nonce \n data`) for the key's scope and accepts read scopes only. The private WebSocket logs in
//! the same way, asking for read scopes only.
//!
//! Amounts: inverse futures count in USD (a BTC-PERPETUAL position of 50 is 50 USD), linear futures and options
//! in the base coin. Inverse results and fees are in the coin and are converted to USD at the index price of
//! the trade (or of the log entry).

use crate::history::{int, num, pause, text};
use crate::live::{AccountView, CloseResult};
use crate::stream::{Event, OrderEvent, StreamError};
use crate::{
    encode_query, Client, ExchangeError, HttpRequest, KeyCheck, KeyProblem, Keys, ProblemCode,
    WsFrame,
};
use sealpilot_core::live::{Order, Position, Stop};
use sealpilot_core::{Dir, Fill, Income, IncomeKind, PosSide, Side};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::timeout;

pub const DERIBIT_WS: &str = "wss://www.deribit.com/ws/api/v2";
const API: &str = "/api/v2";
/// The settlement currencies an account may hold (`private/get_account_summaries` says which it has).
pub const DERIBIT_CURRENCIES: [&str; 4] = ["BTC", "ETH", "USDC", "USDT"];
/// First sync of a Deribit account: how far back the API is asked.
pub const DERIBIT_FIRST_SYNC_DAYS: i64 = 365;
/// The scopes the WebSocket login asks for: read only, whatever the key allows.
pub const DERIBIT_WS_SCOPE: &str = "account:read trade:read";
/// What the key check asks `public/auth` for: every write scope, for 60 seconds. Deribit grants each one only
/// as far as the key allows ("the server narrows scopes to the key's configured scope"), so the answer is the
/// key's real access.
pub const DERIBIT_PROBE_SCOPE: &str =
    "account:read_write trade:read_write wallet:read_write block_trade:read_write block_rfq:read_write expires:60";
const DAY: i64 = 86_400_000;

static NONCE: AtomicU64 = AtomicU64::new(0);

/// A single-use nonce (time and a counter).
pub fn deribit_nonce() -> String {
    let n = NONCE.fetch_add(1, Ordering::Relaxed);
    let t = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
    format!("{t:x}{n:x}")
}

// ------------------------------------------------------------------------------------------- signing

/// What `public/auth` with `client_signature` signs: `timestamp \n nonce \n data`.
pub fn deribit_auth_payload(ts: i64, nonce: &str, data: &str) -> String {
    format!("{ts}\n{nonce}\n{data}")
}

/// What the REST `deri-hmac-sha256` scheme signs: `timestamp \n nonce \n METHOD \n URI \n body \n`.
pub fn deribit_rest_payload(ts: i64, nonce: &str, method: &str, uri: &str, body: &str) -> String {
    format!(
        "{ts}\n{nonce}\n{}\n{uri}\n{body}\n",
        method.to_ascii_uppercase()
    )
}

/// Hex of HMAC-SHA256 (for tools and tests; inside SealPilot the vault signs).
pub fn deribit_sign(secret: &str, payload: &str) -> String {
    use hmac::{Hmac, KeyInit, Mac};
    let mut m = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).expect("hmac key");
    m.update(payload.as_bytes());
    hex::encode(m.finalize().into_bytes())
}

/// The `Authorization` header of a signed REST request.
pub fn deribit_auth_header(client_id: &str, ts: i64, nonce: &str, sig: &str) -> String {
    format!("deri-hmac-sha256 id={client_id},ts={ts},nonce={nonce},sig={sig}")
}

// ------------------------------------------------------------------------------------------- key check

/// The scope `public/auth` granted to [`DERIBIT_PROBE_SCOPE`]: the server narrows each requested scope to the
/// key's own, so a write scope coming back means the key can write. The key must hold read scopes only, and at
/// least `trade:read` (positions, orders, trades) and `account:read` (summaries, transaction log).
pub fn deribit_key_check(scope: &str) -> KeyCheck {
    let parts: Vec<&str> = scope.split_whitespace().collect();
    let mut problems = Vec::new();
    let writable: Vec<&str> = parts
        .iter()
        .copied()
        .filter(|p| p.ends_with(":read_write") || p.ends_with(":write"))
        .collect();
    if !writable.is_empty() {
        problems.push(KeyProblem::with(
            "deribit",
            ProblemCode::ExtraPermissions,
            writable.join(", "),
        ));
    }
    let can = |s: &str| parts.iter().any(|p| *p == s || *p == format!("{s}_write"));
    for need in ["trade:read", "account:read"] {
        if !can(need) {
            problems.push(KeyProblem::with("deribit", ProblemCode::MissingScope, need));
        }
    }
    let ip = parts
        .iter()
        .find_map(|p| p.strip_prefix("ip:"))
        .map(|v| v != "*");
    KeyCheck {
        read_only: problems.is_empty(),
        problems,
        account_kind: "deribit".into(),
        ip_restricted: ip,
    }
}

// ------------------------------------------------------------------------------------------- instruments

/// Linear (USDC- or USDT-settled) instruments carry the settlement currency in their first part: `BTC_USDC-PERPETUAL`.
pub fn deribit_linear(inst: &str) -> bool {
    inst.split('-').next().is_some_and(|p| p.contains('_'))
}

/// `BTC-27DEC24-60000-C`.
pub fn deribit_is_option(inst: &str) -> bool {
    let p: Vec<&str> = inst.split('-').collect();
    p.len() == 4 && matches!(p[3], "C" | "P")
}

/// `BTC-PERPETUAL`, `BTC_USDC-PERPETUAL` → `BTC`.
pub fn deribit_base(inst: &str) -> String {
    inst.split(['-', '_']).next().unwrap_or("").to_string()
}

/// The currency the instrument settles in: the coin for inverse instruments, USDC/USDT for linear ones.
pub fn deribit_currency(inst: &str) -> String {
    let first = inst.split('-').next().unwrap_or("");
    match first.split_once('_') {
        Some((_, q)) => q.to_string(),
        None => first.to_string(),
    }
}

fn stable(ccy: &str) -> bool {
    matches!(ccy, "USDC" | "USDT" | "USD")
}

fn opt(x: f64) -> Option<f64> {
    (x.is_finite() && x > 0.0).then_some(x)
}

fn dir_of(direction: &str) -> Dir {
    if direction == "sell" {
        Dir::Short
    } else {
        Dir::Long
    }
}

/// A futures amount in the base coin: inverse amounts are USD.
fn coin_qty(inst: &str, amount: f64, price: f64) -> f64 {
    if deribit_is_option(inst) || deribit_linear(inst) {
        amount.abs()
    } else if price > 0.0 {
        amount.abs() / price
    } else {
        0.0
    }
}

// ------------------------------------------------------------------------------------------- mapping

/// Open positions (`private/get_positions`). Futures fully; options read-only in Live, valued in USD at the
/// index (notional: the underlying amount × index).
pub fn deribit_positions(list: &[Value], account: i64) -> Vec<Position> {
    list.iter()
        .filter_map(|p| {
            let size = num(p, "size");
            if size == 0.0 || text(p, "direction") == "zero" {
                return None;
            }
            let inst = text(p, "instrument_name");
            let kind = text(p, "kind");
            let lin = deribit_linear(&inst);
            let idx = num(p, "index_price");
            let rate = if lin { 1.0 } else { idx };
            let dir = dir_of(&text(p, "direction"));
            let base = deribit_base(&inst);
            match kind.as_str() {
                "future" => {
                    let mark = num(p, "mark_price");
                    let qty = match num(p, "size_currency").abs() {
                        q if q > 0.0 => q,
                        _ => coin_qty(&inst, size, mark),
                    };
                    Some(Position {
                        account,
                        inst,
                        base,
                        dir,
                        qty,
                        entry: num(p, "average_price"),
                        mark,
                        upl: num(p, "floating_profit_loss") * rate,
                        notional: qty * mark,
                        opened_ms: None,
                        leverage: opt(num(p, "leverage")),
                        liq_px: opt(num(p, "estimated_liquidation_price")),
                    })
                }
                "option" => {
                    let qty = size.abs();
                    let entry = match p.get("average_price_usd") {
                        Some(v) if !v.is_null() => num(p, "average_price_usd"),
                        _ => num(p, "average_price") * rate,
                    };
                    let upl = match p.get("floating_profit_loss_usd") {
                        Some(v) if !v.is_null() => num(p, "floating_profit_loss_usd"),
                        _ => num(p, "floating_profit_loss") * rate,
                    };
                    Some(Position {
                        account,
                        inst,
                        base,
                        dir,
                        qty,
                        entry,
                        mark: num(p, "mark_price") * rate,
                        upl,
                        notional: qty * idx,
                        opened_ms: None,
                        leverage: None,
                        liq_px: None,
                    })
                }
                _ => None,
            }
        })
        .collect()
}

fn is_trigger(o: &Value) -> bool {
    let t = text(o, "order_type");
    t.starts_with("stop_")
        || t.starts_with("take_")
        || t == "trailing_stop"
        || num(o, "trigger_price") > 0.0
}

/// Plain open orders (trigger orders waiting for their price are stops or take-profits, not orders).
pub fn deribit_orders(list: &[Value], account: i64) -> Vec<Order> {
    list.iter()
        .filter(|o| !(is_trigger(o) && text(o, "order_state") == "untriggered"))
        .filter(|o| {
            let i = text(o, "instrument_name");
            !i.is_empty() && !i.contains("FS-") && i.split('-').count() <= 4
        })
        .map(|o| {
            let inst = text(o, "instrument_name");
            let left = (num(o, "amount") - num(o, "filled_amount")).max(0.0);
            Order {
                account,
                qty: coin_qty(&inst, left, num(o, "price")),
                side: text(o, "direction"),
                dir: None,
                px: num(o, "price"),
                kind: text(o, "order_type"),
                reduce_only: o
                    .get("reduce_only")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                id: text(o, "order_id"),
                inst,
            }
        })
        .collect()
}

/// Untriggered stop orders on the losing side of a futures position.
pub fn deribit_stops(orders: &[Value], positions: &[Position], account: i64) -> Vec<Stop> {
    let mut out: Vec<Stop> = Vec::new();
    for o in orders {
        if !is_trigger(o) || text(o, "order_state") != "untriggered" {
            continue;
        }
        let inst = text(o, "instrument_name");
        if deribit_is_option(&inst) {
            continue;
        }
        // A sell closes a long, a buy closes a short.
        let dir = if text(o, "direction") == "sell" {
            Dir::Long
        } else {
            Dir::Short
        };
        let Some(p) = positions.iter().find(|p| p.inst == inst && p.dir == dir) else {
            continue;
        };
        let trig = num(o, "trigger_price");
        let losing = trig > 0.0
            && match dir {
                Dir::Long => trig < p.mark,
                Dir::Short => trig > p.mark,
            };
        if !losing {
            continue;
        }
        let amount = num(o, "amount").abs();
        // Inverse sizes are USD: the position's USD size is its coin quantity × mark.
        let held = if deribit_linear(&inst) {
            p.qty
        } else {
            p.qty * p.mark
        };
        let frac = if amount > 0.0 && held > 0.0 {
            (amount / held).min(1.0)
        } else {
            1.0
        };
        if !out
            .iter()
            .any(|s| s.inst == inst && s.dir == dir && s.trigger == trig)
        {
            out.push(Stop {
                account,
                inst,
                dir,
                trigger: trig,
                frac,
            });
        }
    }
    out
}

/// A trade (`get_user_trades_*`) as a fill, in USD. `None` for combos and spot.
pub fn deribit_fill(t: &Value) -> Option<Fill> {
    let inst = text(t, "instrument_name");
    if inst.is_empty() || inst.contains('/') || t.get("combo_id").is_some_and(|c| !c.is_null()) {
        return None;
    }
    let option = deribit_is_option(&inst);
    let lin = deribit_linear(&inst);
    let idx = num(t, "index_price");
    let rate = if lin { 1.0 } else { idx };
    let price = num(t, "price");
    let fee_rate = if stable(&text(t, "fee_currency")) {
        1.0
    } else {
        idx
    };
    Some(Fill {
        qty: coin_qty(&inst, num(t, "amount"), price),
        px: if option { price * rate } else { price },
        ts: int(t, "timestamp"),
        side: if text(t, "direction") == "sell" {
            Side::Sell
        } else {
            Side::Buy
        },
        pos_side: PosSide::Both,
        // Deribit's fee is positive for a cost and negative for a rebate.
        fee: -num(t, "fee") * fee_rate,
        realized: num(t, "profit_loss") * rate,
        maker: text(t, "liquidity") == "M",
        trade_id: text(t, "trade_id"),
        order_id: text(t, "order_id"),
        inst,
    })
}

/// The account's own order was the one under liquidation.
pub fn deribit_liquidated(t: &Value) -> bool {
    if text(t, "order_type") == "liquidation" {
        return true;
    }
    let l = text(t, "liquidation");
    let role = text(t, "liquidity");
    !l.is_empty() && !role.is_empty() && l.contains(role.as_str())
}

/// The USD value of one coin of a transaction-log entry's currency.
fn log_rate(r: &Value) -> f64 {
    if stable(&text(r, "currency")) {
        return 1.0;
    }
    for k in ["index_price", "price", "mark_price"] {
        if k == "price" && text(r, "price_currency") != "USD" {
            continue;
        }
        let x = num(r, k);
        if x > 0.0 {
            return x;
        }
    }
    0.0
}

/// Funding of perpetuals, from a transaction-log entry (`interest_pl`), with its id.
pub fn deribit_log_income(r: &Value) -> Option<(Income, String)> {
    let inst = text(r, "instrument_name");
    let interest = num(r, "interest_pl");
    if interest == 0.0 || !inst.ends_with("PERPETUAL") {
        return None;
    }
    Some((
        Income {
            ts: int(r, "timestamp"),
            kind: IncomeKind::Funding,
            amount: interest * log_rate(r),
            inst,
        },
        format!("deribit-{}-{}-funding", text(r, "currency"), text(r, "id")),
    ))
}

/// A dated future delivered at expiry closes the position without a trade: the delivery entry as a fill.
pub fn deribit_delivery_fill(r: &Value) -> Option<Fill> {
    let inst = text(r, "instrument_name");
    if text(r, "type") != "delivery" || inst.is_empty() || deribit_is_option(&inst) {
        return None;
    }
    let price = num(r, "price");
    let rate = log_rate(r);
    Some(Fill {
        qty: coin_qty(&inst, num(r, "amount"), price),
        px: price,
        ts: int(r, "timestamp"),
        side: if text(r, "side").ends_with("sell") {
            Side::Sell
        } else {
            Side::Buy
        },
        pos_side: PosSide::Both,
        fee: -num(r, "commission").abs() * rate,
        realized: num(r, "cashflow") * rate,
        maker: false,
        trade_id: format!("delivery-{}", text(r, "id")),
        order_id: String::new(),
        inst,
    })
}

/// The result of the closing trades of `inst` on the `dir` side since `since_ms` (fees of every trade of the
/// instrument in that time included).
pub fn deribit_close_of(
    trades: &[Value],
    inst: &str,
    dir: Dir,
    since_ms: i64,
) -> Option<CloseResult> {
    let mine: Vec<&Value> = trades
        .iter()
        .filter(|t| text(t, "instrument_name") == inst && int(t, "timestamp") >= since_ms)
        .collect();
    let closing = |t: &&Value| match dir {
        Dir::Long => text(t, "direction") == "sell",
        Dir::Short => text(t, "direction") == "buy",
    };
    if !mine
        .iter()
        .any(|t| closing(t) && num(t, "profit_loss") != 0.0)
    {
        return None;
    }
    let fills: Vec<Fill> = mine.iter().filter_map(|t| deribit_fill(t)).collect();
    Some(CloseResult {
        pnl: fills.iter().map(|f| f.realized + f.fee).sum(),
        liquidated: mine.iter().any(|t| closing(t) && deribit_liquidated(t)),
    })
}

fn result_of(v: &Value, status: u16) -> Result<Value, ExchangeError> {
    if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
        return Err(ExchangeError::Refused(format!(
            "Deribit {} {}",
            text(e, "code"),
            text(e, "message")
        )));
    }
    match v.get("result") {
        Some(r) => Ok(r.clone()),
        None => Err(ExchangeError::Refused(format!("Deribit HTTP {status}"))),
    }
}

// ------------------------------------------------------------------------------------------- requests

impl Client {
    /// A public JSON-RPC method over HTTP GET; returns `result`.
    pub async fn deribit_public(
        &self,
        method: &str,
        q: &[(&str, String)],
    ) -> Result<Value, ExchangeError> {
        let qs = encode_query(q);
        let url = format!("{}{API}/public/{method}?{qs}", self.deribit_base);
        let r = self.transport.send(HttpRequest::get(url), None).await?;
        if r.status == 451 {
            return Err(ExchangeError::Restricted);
        }
        if r.status == 429 {
            return Err(ExchangeError::Refused(
                "Deribit HTTP 429 too_many_requests".into(),
            ));
        }
        let v: Value = serde_json::from_slice(&r.body)
            .map_err(|_| ExchangeError::Refused(format!("Deribit HTTP {}", r.status)))?;
        result_of(&v, r.status)
    }

    /// A private method, signed with `deri-hmac-sha256` through the vault; returns `result`.
    pub async fn deribit_get(
        &self,
        c: &dyn Keys,
        method: &str,
        q: &[(&str, String)],
    ) -> Result<Value, ExchangeError> {
        let qs = encode_query(q);
        let uri = if qs.is_empty() {
            format!("{API}/private/{method}")
        } else {
            format!("{API}/private/{method}?{qs}")
        };
        let ts = chrono::Utc::now().timestamp_millis();
        let nonce = deribit_nonce();
        let sig = hex::encode(
            c.hmac_sha256(deribit_rest_payload(ts, &nonce, "GET", &uri, "").as_bytes())
                .await?,
        );
        let req = HttpRequest::get(format!("{}{uri}", self.deribit_base)).header(
            "Authorization",
            deribit_auth_header(c.key(), ts, &nonce, &sig),
        );
        let r = self.transport.send(req, Some(c)).await?;
        if r.status == 451 {
            return Err(ExchangeError::Restricted);
        }
        if r.status == 429 {
            return Err(ExchangeError::Refused(
                "Deribit HTTP 429 too_many_requests".into(),
            ));
        }
        let v: Value = serde_json::from_slice(&r.body)
            .map_err(|_| ExchangeError::Refused(format!("Deribit HTTP {}", r.status)))?;
        result_of(&v, r.status)
    }

    /// Asks `public/auth` for the key's scope (signed, the secret is not sent) and checks it.
    pub async fn deribit_check(&self, c: &dyn Keys) -> Result<KeyCheck, ExchangeError> {
        let ts = chrono::Utc::now().timestamp_millis();
        let nonce = deribit_nonce();
        let sig = hex::encode(
            c.hmac_sha256(deribit_auth_payload(ts, &nonce, "").as_bytes())
                .await?,
        );
        let r = self
            .deribit_public(
                "auth",
                &[
                    ("grant_type", "client_signature".into()),
                    ("client_id", c.key().to_string()),
                    ("timestamp", ts.to_string()),
                    ("nonce", nonce),
                    ("data", String::new()),
                    ("signature", sig),
                    ("scope", DERIBIT_PROBE_SCOPE.into()),
                ],
            )
            .await?;
        // The short-lived token is dropped: requests are signed one by one.
        Ok(deribit_key_check(&text(&r, "scope")))
    }

    /// The account's settlement currencies with their equity (`private/get_account_summaries`).
    pub async fn deribit_summaries(&self, c: &dyn Keys) -> Result<Vec<Value>, ExchangeError> {
        let r = self.deribit_get(c, "get_account_summaries", &[]).await?;
        let list = match &r {
            Value::Array(a) => a.clone(),
            _ => r
                .get("summaries")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        };
        Ok(list
            .into_iter()
            .filter(|s| DERIBIT_CURRENCIES.contains(&text(s, "currency").as_str()))
            .collect())
    }

    async fn deribit_currencies(&self, c: &dyn Keys) -> Result<Vec<String>, ExchangeError> {
        Ok(self
            .deribit_summaries(c)
            .await?
            .iter()
            .map(|s| text(s, "currency"))
            .collect())
    }

    /// USD per coin from the index (`btc_usd`, ...); 1 for stablecoins.
    pub async fn deribit_index(&self, ccy: &str) -> Result<f64, ExchangeError> {
        if stable(ccy) {
            return Ok(1.0);
        }
        let r = self
            .deribit_public(
                "get_index_price",
                &[("index_name", format!("{}_usd", ccy.to_ascii_lowercase()))],
            )
            .await?;
        opt(num(&r, "index_price")).ok_or(ExchangeError::Missing("Deribit index price"))
    }

    pub async fn deribit_view(
        &self,
        c: &dyn Keys,
        account: i64,
    ) -> Result<AccountView, ExchangeError> {
        let q_pos = [("currency", "any".to_string())];
        let q_trig = [("type", "trigger_all".to_string())];
        let (raw, all_val, triggers_val) = tokio::try_join!(
            self.deribit_get(c, "get_positions", &q_pos),
            self.deribit_get(c, "get_open_orders", &[]),
            self.deribit_get(c, "get_open_orders", &q_trig),
        )?;
        let positions =
            deribit_positions(raw.as_array().map(Vec::as_slice).unwrap_or(&[]), account);
        let mut all = all_val.as_array().cloned().unwrap_or_default();
        let triggers = triggers_val.as_array().cloned().unwrap_or_default();
        let seen: HashSet<String> = all.iter().map(|o| text(o, "order_id")).collect();
        all.extend(
            triggers
                .into_iter()
                .filter(|o| !seen.contains(&text(o, "order_id"))),
        );
        Ok(AccountView {
            stops: deribit_stops(&all, &positions, account),
            orders: deribit_orders(&all, account),
            positions,
        })
    }

    /// Total equity of every settlement currency, USD at the index.
    pub async fn deribit_equity(&self, c: &dyn Keys) -> Result<f64, ExchangeError> {
        let s = self.deribit_summaries(c).await?;
        if s.is_empty() {
            return Err(ExchangeError::Missing("Deribit account summary"));
        }
        let mut total = 0.0;
        for x in &s {
            let eq = num(x, "equity");
            if eq != 0.0 {
                total += eq * self.deribit_index(&text(x, "currency")).await?;
            }
        }
        Ok(total)
    }

    /// Trades of one settlement currency between two times (inclusive), oldest first. `kind`: `future`, `any`.
    pub async fn deribit_trades(
        &self,
        c: &dyn Keys,
        currency: &str,
        kind: &str,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut out: Vec<Value> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut start = from_ms;
        for _ in 0..500 {
            let r = self
                .deribit_get(
                    c,
                    "get_user_trades_by_currency_and_time",
                    &[
                        ("currency", currency.to_string()),
                        ("kind", kind.to_string()),
                        ("start_timestamp", start.to_string()),
                        ("end_timestamp", to_ms.to_string()),
                        ("count", "1000".into()),
                        ("sorting", "asc".into()),
                        ("historical", "true".into()),
                    ],
                )
                .await?;
            let trades = r
                .get("trades")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let last = trades
                .iter()
                .map(|t| int(t, "timestamp"))
                .max()
                .unwrap_or(start);
            let mut fresh = 0;
            for t in trades {
                if seen.insert(text(&t, "trade_id")) {
                    out.push(t);
                    fresh += 1;
                }
            }
            let more = r.get("has_more").and_then(Value::as_bool).unwrap_or(false);
            if !more || fresh == 0 {
                break;
            }
            start = last;
            pause(150).await;
        }
        Ok(out)
    }

    /// Transaction-log entries of one currency between two times.
    pub async fn deribit_log(
        &self,
        c: &dyn Keys,
        currency: &str,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut out = Vec::new();
        let mut cont: Option<String> = None;
        for _ in 0..500 {
            let mut q = vec![
                ("currency", currency.to_string()),
                ("start_timestamp", from_ms.to_string()),
                ("end_timestamp", to_ms.to_string()),
                ("count", "1000".to_string()),
            ];
            if let Some(c) = &cont {
                q.push(("continuation", c.clone()));
            }
            let r = self.deribit_get(c, "get_transaction_log", &q).await?;
            out.extend(
                r.get("logs")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
            );
            match r.get("continuation") {
                Some(Value::Number(n)) => cont = Some(n.to_string()),
                Some(Value::String(s)) if !s.is_empty() => cont = Some(s.clone()),
                _ => break,
            }
            pause(150).await;
        }
        Ok(out)
    }

    /// Trade results (futures and options), fees and funding since `start_ms`, USD.
    pub async fn deribit_realized_since(
        &self,
        c: &dyn Keys,
        start_ms: i64,
        now_ms: i64,
    ) -> Result<f64, ExchangeError> {
        let mut total = 0.0;
        for ccy in self.deribit_currencies(c).await? {
            total += self
                .deribit_trades(c, &ccy, "any", start_ms, now_ms)
                .await?
                .iter()
                .filter_map(deribit_fill)
                .map(|f| f.realized + f.fee)
                .sum::<f64>();
            total += self
                .deribit_log(c, &ccy, start_ms, now_ms)
                .await?
                .iter()
                .filter_map(deribit_log_income)
                .map(|(i, _)| i.amount)
                .sum::<f64>();
        }
        Ok(total)
    }

    pub async fn deribit_close_result(
        &self,
        c: &dyn Keys,
        inst: &str,
        dir: Dir,
        opened_ms: i64,
        now_ms: i64,
    ) -> Result<Option<CloseResult>, ExchangeError> {
        let since = opened_ms - 60_000;
        let kind = if deribit_is_option(inst) {
            "option"
        } else {
            "future"
        };
        let trades = self
            .deribit_trades(
                c,
                &deribit_currency(inst),
                kind,
                since,
                now_ms.max(since + 1),
            )
            .await?;
        Ok(deribit_close_of(&trades, inst, dir, since))
    }

    /// New futures history: fills (trades and deliveries), funding and liquidation markers.
    pub async fn deribit_history(
        &self,
        c: &dyn Keys,
        fills_from_ms: i64,
        income_from_ms: i64,
        now_ms: i64,
    ) -> Result<(Vec<Fill>, Vec<(Income, String)>), ExchangeError> {
        let mut fills = Vec::new();
        let mut income = Vec::new();
        for ccy in self.deribit_currencies(c).await? {
            for t in self
                .deribit_trades(c, &ccy, "future", fills_from_ms, now_ms)
                .await?
            {
                let Some(f) = deribit_fill(&t) else { continue };
                // Options are shown in Live but kept out of the trade history.
                if deribit_is_option(&f.inst) {
                    continue;
                }
                if deribit_liquidated(&t) {
                    // Marks the trip as liquidated; the liquidation fee is already in the fill's fee.
                    income.push((
                        Income {
                            ts: f.ts,
                            kind: IncomeKind::LiquidationFee,
                            inst: f.inst.clone(),
                            amount: 0.0,
                        },
                        format!("deribit-liq-{}", f.trade_id),
                    ));
                }
                fills.push(f);
            }
            for r in self.deribit_log(c, &ccy, income_from_ms, now_ms).await? {
                if let Some(i) = deribit_log_income(&r) {
                    income.push(i);
                }
                if let Some(f) = deribit_delivery_fill(&r) {
                    if f.ts >= fills_from_ms {
                        fills.push(f);
                    }
                }
            }
        }
        Ok((fills, income))
    }
}

/// How far back the first sync of a Deribit account reads.
pub fn deribit_first_sync(now_ms: i64) -> i64 {
    now_ms - DERIBIT_FIRST_SYNC_DAYS * DAY
}

// ------------------------------------------------------------------------------------------- stream

fn order_status(o: &Value) -> &'static str {
    match text(o, "order_state").as_str() {
        "open" if num(o, "filled_amount") > 0.0 => "partial",
        "open" | "untriggered" => "new",
        "filled" => "filled",
        "cancelled" | "rejected" => "canceled",
        _ => "other",
    }
}

/// An order from `user.orders.*`.
pub fn deribit_order_event(o: &Value) -> OrderEvent {
    let inst = text(o, "instrument_name");
    let avg = num(o, "average_price");
    let px = num(o, "price");
    let unit = if avg > 0.0 { avg } else { px };
    OrderEvent {
        ts: int(o, "last_update_timestamp").max(int(o, "creation_timestamp")),
        side: text(o, "direction"),
        status: order_status(o).into(),
        kind: text(o, "order_type"),
        px,
        qty: coin_qty(&inst, num(o, "amount"), unit),
        filled: coin_qty(&inst, num(o, "filled_amount"), unit),
        avg,
        reduce_only: o
            .get("reduce_only")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        pnl: 0.0,
        liquidation: o
            .get("is_liquidation")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        id: text(o, "order_id"),
        inst,
    }
}

/// Events from one notification (`method: subscription`).
pub fn deribit_events(m: &Value) -> Vec<Event> {
    if text(m, "method") != "subscription" {
        return Vec::new();
    }
    let params = m.get("params").cloned().unwrap_or(Value::Null);
    let channel = text(&params, "channel");
    let data = params.get("data").cloned().unwrap_or(Value::Null);
    let items = |v: &Value| match v {
        Value::Array(a) => a.clone(),
        Value::Null => Vec::new(),
        x => vec![x.clone()],
    };
    if channel.starts_with("user.orders.") {
        items(&data)
            .iter()
            .map(|o| {
                // Stop and take-profit orders changing: the stops are read again.
                if is_trigger(o)
                    && matches!(
                        text(o, "order_state").as_str(),
                        "untriggered" | "cancelled" | "rejected"
                    )
                {
                    Event::AlgoChanged
                } else {
                    Event::Order(deribit_order_event(o))
                }
            })
            .collect()
    } else if channel.starts_with("user.changes.") {
        // Orders come on user.orders; trades and positions mean the account changed.
        let moved = ["trades", "positions"].iter().any(|k| {
            data.get(*k)
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
        });
        if moved {
            vec![Event::AccountChanged]
        } else {
            Vec::new()
        }
    } else if channel == "user.liquidation" {
        vec![Event::AccountChanged]
    } else {
        Vec::new()
    }
}

fn rpc(id: u64, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

/// One private connection: logs in with a read-only scope, keeps the heartbeat, forwards order and account
/// events. Returns when it drops; the caller reconnects.
pub async fn deribit_stream(
    client: &Client,
    c: &dyn Keys,
    tx: &mpsc::Sender<Event>,
) -> Result<(), StreamError> {
    let mut ws = timeout(Duration::from_secs(15), client.transport.ws(DERIBIT_WS))
        .await
        .map_err(|e| StreamError::Connect(e.to_string()))??;
    let ts = chrono::Utc::now().timestamp_millis();
    let nonce = deribit_nonce();
    let sig = hex::encode(
        c.hmac_sha256(deribit_auth_payload(ts, &nonce, "").as_bytes())
            .await?,
    );
    ws.send(rpc(
        1,
        "public/auth",
        json!({"grant_type": "client_signature", "client_id": c.key(), "timestamp": ts, "nonce": nonce,
            "data": "", "signature": sig, "scope": DERIBIT_WS_SCOPE}),
    ))
    .await?;
    let mut ok = false;
    for _ in 0..5 {
        let Some(m) = timeout(Duration::from_secs(15), ws.recv())
            .await
            .map_err(|e| StreamError::Connect(e.to_string()))?
        else {
            break;
        };
        let WsFrame::Text(t) = m? else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&t) else {
            continue;
        };
        if v.get("id").and_then(Value::as_u64) != Some(1) {
            continue;
        }
        if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
            return Err(StreamError::Refused(format!(
                "Deribit login: {} {}",
                text(e, "code"),
                text(e, "message")
            )));
        }
        ok = v.get("result").is_some();
        break;
    }
    if !ok {
        return Err(StreamError::Refused("Deribit login: no reply".into()));
    }
    ws.send(rpc(2, "public/set_heartbeat", json!({"interval": 30})))
        .await?;
    ws.send(rpc(
        3,
        "private/subscribe",
        json!({"channels": ["user.orders.any.any.raw", "user.changes.any.any.raw", "user.liquidation"]}),
    ))
    .await?;
    let mut next_id = 10u64;
    loop {
        match timeout(Duration::from_secs(45), ws.recv()).await {
            Err(_) => {
                next_id += 1;
                ws.send(rpc(next_id, "public/test", json!({}))).await?
            }
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    if text(&v, "method") == "heartbeat" {
                        if v.get("params").map(|p| text(p, "type")).as_deref()
                            == Some("test_request")
                        {
                            next_id += 1;
                            ws.send(rpc(next_id, "public/test", json!({}))).await?;
                        }
                        continue;
                    }
                    if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
                        return Err(StreamError::Refused(format!(
                            "Deribit stream: {} {}",
                            text(e, "code"),
                            text(e, "message")
                        )));
                    }
                    for e in deribit_events(&v) {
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
