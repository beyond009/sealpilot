//! Coinbase Advanced Trade: US futures (Coinbase Financial Markets, `…-CDE`: fixed-maturity and perpetual-style),
//! open orders, and fills of futures and USD-quoted spot. GET requests only.
//!
//! Authentication (docs.cdp.coinbase.com, "Coinbase App API Key Authentication"): every request carries a fresh
//! JWT signed ES256 with the CDP key's EC private key: header `{alg: ES256, kid: <key name>, nonce, typ: JWT}`,
//! claims `{iss: "cdp", sub: <key name>, nbf, exp: nbf + 120, uri: "GET api.coinbase.com/api/v3/…"}`; the
//! WebSocket JWT has no `uri`. The ECDSA signature is the vault's (`Keys::es256`): the private key never reaches
//! this crate.
//!
//! Coinbase fills carry no realized P&L, so [`Book`] replays them (average cost per product) to give each closing
//! fill its result; the plugin keeps the book between runs. Spot sells of coins bought before the data starts (or
//! deposited) are left out, and spot never goes short.
//!
//! The international perpetuals (INTX) moved to a separate gateway on 1 October 2026 and are not read here.

use crate::candles::{window, Candles};
use crate::history::{int, num, text};
use crate::live::{AccountView, CloseResult};
use crate::stream::{Event, OrderEvent, StreamError};
use crate::{Client, ExchangeError, HttpRequest, KeyCheck, Keys, WsFrame};
use base64::Engine;
use sealpilot_core::live::{Order, Position, Stop};
use sealpilot_core::trips::base_of;
use sealpilot_core::{Dir, Fill, PosSide, Side};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::timeout;

pub const COINBASE_WS_USER: &str = "wss://advanced-trade-ws-user.coinbase.com";
const BROKERAGE: &str = "/api/v3/brokerage";
/// JWT lifetime the docs give.
const JWT_SECONDS: i64 = 120;
/// Product details are re-read after this long.
const PRODUCT_TTL_MS: i64 = 6 * 3_600_000;
/// Processed fills kept for the daily result and close results.
const RECENT_MS: i64 = 8 * 86_400_000;
const RECENT_MAX: usize = 3000;
/// Coinbase sends a heartbeat every second; this long without a message means the connection is dead.
const SILENCE: Duration = Duration::from_secs(30);

/// What a fill or position needs to know about its product.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Product {
    pub futures: bool,
    /// Base units per contract (futures); 1 for spot.
    pub contract_size: f64,
    /// The quote currency ("USD", "USDC", "BTC", …).
    pub quote: String,
}

pub type Products = HashMap<String, (i64, Product)>;

pub fn coinbase_product(v: &Value) -> Product {
    let fd = v
        .get("future_product_details")
        .cloned()
        .unwrap_or(Value::Null);
    let futures = text(v, "product_type") == "FUTURE";
    let cs = num(&fd, "contract_size");
    let quote = match text(v, "quote_currency_id") {
        q if !q.is_empty() => q,
        _ => text(v, "product_id")
            .split('-')
            .nth(1)
            .unwrap_or("USD")
            .to_string(),
    };
    Product {
        futures,
        contract_size: if futures && cs > 0.0 { cs } else { 1.0 },
        quote: if futures { "USD".into() } else { quote },
    }
}

fn is_usd(q: &str) -> bool {
    matches!(q, "USD" | "USDC" | "USDT")
}

fn b64url(b: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

fn ms_of(s: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

fn rfc3339(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

static NONCE_SEQ: AtomicU64 = AtomicU64::new(0);

/// A JWT nonce: unique per token (time, a counter and the request, hashed).
fn jwt_nonce(uri: &str) -> String {
    let n = NONCE_SEQ.fetch_add(1, Ordering::Relaxed);
    let t = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
    let d = Sha256::digest(format!("{t}:{n}:{uri}").as_bytes());
    hex::encode(&d[..16])
}

/// `base64url(header).base64url(claims)`: the part of a JWT the signature covers.
pub fn jwt_signing_input(key: &str, uri: Option<&str>, now_s: i64, nonce: &str) -> String {
    let header = json!({"alg": "ES256", "kid": key, "nonce": nonce, "typ": "JWT"});
    let mut claims = json!({"iss": "cdp", "sub": key, "nbf": now_s, "exp": now_s + JWT_SECONDS});
    if let Some(u) = uri {
        claims["uri"] = json!(u);
    }
    format!(
        "{}.{}",
        b64url(header.to_string().as_bytes()),
        b64url(claims.to_string().as_bytes())
    )
}

/// A JWT for one request (`uri` = "GET api.coinbase.com/api/v3/…") or for a WebSocket subscribe (`None`).
pub async fn coinbase_jwt(c: &dyn Keys, uri: Option<&str>) -> Result<String, ExchangeError> {
    let now = chrono::Utc::now().timestamp();
    let input = jwt_signing_input(c.key(), uri, now, &jwt_nonce(uri.unwrap_or("ws")));
    let sig = c.es256(input.as_bytes()).await?;
    Ok(format!("{input}.{}", b64url(&sig)))
}

/// The key check (`/key_permissions`): it must view, and neither trade nor transfer.
pub fn coinbase_key_check(v: &Value) -> KeyCheck {
    let flag = |k: &str| v.get(k).and_then(Value::as_bool);
    let mut problems = Vec::new();
    if flag("can_view") != Some(true) {
        problems.push("the key cannot view: give it the \"View\" permission".to_string());
    }
    if flag("can_trade") != Some(false) {
        problems.push("the key can trade: create a key with only \"View\"".into());
    }
    if flag("can_transfer") != Some(false) {
        problems.push("the key can transfer funds: create a key with only \"View\"".into());
    }
    KeyCheck {
        read_only: problems.is_empty(),
        problems,
        account_kind: "coinbase".into(),
        // The API does not say whether the key has an IP allowlist.
        ip_restricted: None,
    }
}

fn product_of(products: &HashMap<String, Product>, id: &str) -> Product {
    products.get(id).cloned().unwrap_or(Product {
        futures: id.ends_with("-CDE"),
        contract_size: 1.0,
        quote: "USD".into(),
    })
}

/// US futures positions (`/cfm/positions`). Sizes are contracts: × the product's contract size for coins.
pub fn coinbase_positions(
    list: &[Value],
    products: &HashMap<String, Product>,
    account: i64,
) -> Vec<Position> {
    list.iter()
        .filter(|p| num(p, "number_of_contracts") != 0.0)
        .map(|p| {
            let inst = text(p, "product_id");
            let cs = product_of(products, &inst).contract_size;
            let qty = num(p, "number_of_contracts").abs() * cs;
            let mark = num(p, "current_price");
            Position {
                account,
                base: base_of(&inst),
                dir: if text(p, "side") == "SHORT" {
                    Dir::Short
                } else {
                    Dir::Long
                },
                qty,
                entry: num(p, "avg_entry_price"),
                mark,
                upl: num(p, "unrealized_pnl"),
                notional: qty * mark,
                opened_ms: None,
                leverage: None,
                liq_px: None,
                inst,
            }
        })
        .collect()
}

/// The order's configuration object (`limit_limit_gtc`, `stop_limit_stop_limit_gtc`, …) and its key.
fn config(o: &Value) -> (String, Value) {
    o.get("order_configuration")
        .and_then(Value::as_object)
        .and_then(|m| m.iter().next())
        .map(|(k, v)| (k.clone(), v.clone()))
        .unwrap_or_default()
}

fn kind_of(config_key: &str, order_type: &str) -> String {
    if config_key.starts_with("stop_limit") {
        "stop".into()
    } else if config_key.starts_with("limit") {
        "limit".into()
    } else if config_key.starts_with("market") {
        "market".into()
    } else if config_key.starts_with("trigger_bracket") {
        "bracket".into()
    } else {
        order_type.to_ascii_lowercase()
    }
}

pub fn coinbase_orders(
    list: &[Value],
    products: &HashMap<String, Product>,
    account: i64,
) -> Vec<Order> {
    list.iter()
        .map(|o| {
            let inst = text(o, "product_id");
            let cs = product_of(products, &inst).contract_size;
            let (key, cfg) = config(o);
            let px = match num(&cfg, "limit_price") {
                p if p > 0.0 => p,
                _ => num(&cfg, "stop_price"),
            };
            let size = num(&cfg, "base_size");
            Order {
                account,
                side: text(o, "side").to_ascii_lowercase(),
                dir: None,
                px,
                qty: (size - num(o, "filled_size")).max(0.0) * cs,
                kind: kind_of(&key, &text(o, "order_type")),
                reduce_only: false,
                id: text(o, "order_id"),
                inst,
            }
        })
        .collect()
}

/// Stop-limit orders (and the stop leg of a bracket) that close part or all of a position on its losing side.
pub fn coinbase_stops(
    orders: &[Value],
    positions: &[Position],
    products: &HashMap<String, Product>,
    account: i64,
) -> Vec<Stop> {
    let mut out = Vec::new();
    for o in orders {
        let (key, cfg) = config(o);
        let trigger = if key.starts_with("stop_limit") {
            num(&cfg, "stop_price")
        } else if key.starts_with("trigger_bracket") {
            num(&cfg, "stop_trigger_price")
        } else {
            continue;
        };
        let inst = text(o, "product_id");
        let dir = if text(o, "side") == "SELL" {
            Dir::Long
        } else {
            Dir::Short
        };
        let Some(p) = positions.iter().find(|p| p.inst == inst && p.dir == dir) else {
            continue;
        };
        let losing = match dir {
            Dir::Long => trigger > 0.0 && trigger < p.mark,
            Dir::Short => trigger > p.mark,
        };
        if !losing || p.qty <= 0.0 {
            continue;
        }
        let cs = product_of(products, &inst).contract_size;
        let size = (num(&cfg, "base_size") - num(o, "filled_size")).max(0.0) * cs;
        out.push(Stop {
            account,
            inst,
            dir,
            trigger,
            frac: if size > 0.0 {
                (size / p.qty).min(1.0)
            } else {
                1.0
            },
        });
    }
    out
}

/// One open lot: signed base quantity and its average cost.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Lot {
    pub qty: f64,
    pub avg: f64,
}

/// The replay of an account's fills: where it stopped, the open lots, and processed fills (with their realized
/// result) not yet handed to the history store and of the last days.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Book {
    /// Newest fill time replayed.
    pub cursor_ms: i64,
    /// Trade ids replayed at `cursor_ms` (the next read starts there again).
    pub seen: Vec<String>,
    pub lots: BTreeMap<String, Lot>,
    /// Newest fill time handed to the history store.
    pub handed_ms: i64,
    pub pending: Vec<Fill>,
    pub recent: Vec<Fill>,
}

fn eps(q: f64) -> f64 {
    (q.abs() * 1e-9).max(1e-12)
}

impl Book {
    /// Replays raw fills (any order; already-replayed ones are skipped) and returns the processed fills.
    pub fn apply(
        &mut self,
        raw: &[Value],
        products: &HashMap<String, Product>,
        now_ms: i64,
    ) -> Vec<Fill> {
        let mut rows: Vec<&Value> = raw
            .iter()
            .filter(|r| {
                let t = text(r, "trade_type");
                t.is_empty() || t == "FILL"
            })
            .collect();
        rows.sort_by(|a, b| {
            ms_of(&text(a, "trade_time"))
                .cmp(&ms_of(&text(b, "trade_time")))
                .then_with(|| text(a, "trade_id").cmp(&text(b, "trade_id")))
        });
        let mut out = Vec::new();
        for r in rows {
            let ts = ms_of(&text(r, "trade_time"));
            let id = text(r, "trade_id");
            if ts < self.cursor_ms || (ts == self.cursor_ms && self.seen.contains(&id)) {
                continue;
            }
            if ts > self.cursor_ms {
                self.cursor_ms = ts;
                self.seen.clear();
            }
            self.seen.push(id.clone());
            if let Some(f) = self.replay(r, ts, id, products) {
                out.push(f);
            }
        }
        self.pending.extend(out.iter().cloned());
        self.recent.extend(out.iter().cloned());
        self.recent.retain(|f| f.ts >= now_ms - RECENT_MS);
        if self.recent.len() > RECENT_MAX {
            let cut = self.recent.len() - RECENT_MAX;
            self.recent.drain(..cut);
        }
        out
    }

    fn replay(
        &mut self,
        r: &Value,
        ts: i64,
        id: String,
        products: &HashMap<String, Product>,
    ) -> Option<Fill> {
        let inst = text(r, "product_id");
        let p = product_of(products, &inst);
        if !p.futures && !is_usd(&p.quote) {
            // A coin-quoted spot pair: its result is not in dollars.
            return None;
        }
        let px = num(r, "price");
        let mut size = num(r, "size").abs();
        if r.get("size_in_quote").and_then(Value::as_bool) == Some(true) && px > 0.0 {
            size /= px;
        }
        let mut q = size * p.contract_size;
        if q <= 0.0 || px <= 0.0 {
            return None;
        }
        let side = if text(r, "side") == "SELL" {
            Side::Sell
        } else {
            Side::Buy
        };
        let mut fee = -num(r, "commission");
        let lot = self.lots.entry(inst.clone()).or_default();
        if !p.futures && side == Side::Sell {
            // Spot cannot go short: a sell beyond the coins bought in the data sold coins held before it.
            let held = lot.qty.max(0.0);
            if held <= eps(held) {
                return None;
            }
            if q > held {
                fee *= held / q;
                q = held;
            }
        }
        let d = if side == Side::Buy { q } else { -q };
        let mut realized = 0.0;
        if lot.qty.abs() <= eps(lot.qty) || (lot.qty > 0.0) == (d > 0.0) {
            let n = lot.qty.abs() + q;
            lot.avg = (lot.qty.abs() * lot.avg + q * px) / n;
            lot.qty += d;
        } else {
            let close = q.min(lot.qty.abs());
            let sign = if lot.qty > 0.0 { 1.0 } else { -1.0 };
            realized = close * (px - lot.avg) * sign;
            let before = lot.qty;
            lot.qty += d;
            if lot.qty.abs() <= eps(before) {
                *lot = Lot::default();
            } else if (lot.qty > 0.0) != (before > 0.0) {
                // Crossed zero: the rest opens the other side at this price.
                lot.avg = px;
            }
        }
        Some(Fill {
            inst,
            ts,
            side,
            pos_side: PosSide::Both,
            px,
            qty: q,
            fee,
            realized,
            maker: text(r, "liquidity_indicator") == "MAKER",
            trade_id: id,
            order_id: text(r, "order_id"),
        })
    }

    /// Realized results and fees of the replayed fills since `start_ms`, USD.
    pub fn realized_since(&self, start_ms: i64) -> f64 {
        self.recent
            .iter()
            .filter(|f| f.ts >= start_ms)
            .map(|f| f.realized + f.fee)
            .sum()
    }

    /// The result of a position of `inst` opened at `opened_ms`, once the replay has it flat.
    pub fn close_result(&self, inst: &str, opened_ms: i64) -> Option<CloseResult> {
        let open = self
            .lots
            .get(inst)
            .is_some_and(|l| l.qty.abs() > eps(l.qty));
        let rows: Vec<&Fill> = self
            .recent
            .iter()
            .filter(|f| f.inst == inst && f.ts >= opened_ms - 60_000)
            .collect();
        if open || rows.is_empty() {
            return None;
        }
        Some(CloseResult {
            pnl: rows.iter().map(|f| f.realized + f.fee).sum(),
            liquidated: false,
        })
    }

    /// The fills to hand to the history store; `stored_ms` is the newest fill the store has. If fills handed
    /// before were not stored, the book starts over (the replay is deterministic and the store skips fills it
    /// has), so nothing is lost.
    pub fn needs_restart(&self, stored_ms: Option<i64>) -> bool {
        self.handed_ms > stored_ms.unwrap_or(0)
    }

    pub fn hand_over(&mut self) -> Vec<Fill> {
        let out = std::mem::take(&mut self.pending);
        if let Some(t) = out.iter().map(|f| f.ts).max() {
            self.handed_ms = self.handed_ms.max(t);
        }
        out
    }
}

/// Coinbase candle granularities.
const GRANULARITY: &[(i64, &str)] = &[
    (60_000, "ONE_MINUTE"),
    (300_000, "FIVE_MINUTE"),
    (900_000, "FIFTEEN_MINUTE"),
    (1_800_000, "THIRTY_MINUTE"),
    (3_600_000, "ONE_HOUR"),
    (7_200_000, "TWO_HOUR"),
    (14_400_000, "FOUR_HOUR"),
    (21_600_000, "SIX_HOUR"),
    (86_400_000, "ONE_DAY"),
];

/// Rows of a candles answer, oldest first: `[start ms, open, high, low, close, volume]`.
pub fn coinbase_candle_rows(v: &Value) -> Vec<[f64; 6]> {
    let mut rows: Vec<[f64; 6]> = v
        .get("candles")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|c| {
                    [
                        (int(c, "start") * 1000) as f64,
                        num(c, "open"),
                        num(c, "high"),
                        num(c, "low"),
                        num(c, "close"),
                        num(c, "volume"),
                    ]
                })
                .collect()
        })
        .unwrap_or_default();
    rows.sort_by(|a, b| a[0].total_cmp(&b[0]));
    rows
}

/// The `product_id`s named, each once.
fn product_ids<'a>(rows: impl Iterator<Item = &'a Value>) -> Vec<String> {
    let mut ids: Vec<String> = rows
        .map(|v| text(v, "product_id"))
        .filter(|p| !p.is_empty())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

fn safe(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

impl Client {
    fn coinbase_host(&self) -> &str {
        let b = self.coinbase_base.as_str();
        b.strip_prefix("https://")
            .or_else(|| b.strip_prefix("http://"))
            .unwrap_or(b)
            .trim_end_matches('/')
    }

    /// A signed GET of the Advanced Trade API (`path` under `/api/v3/brokerage`).
    pub async fn coinbase_get(
        &self,
        c: &dyn Keys,
        path: &str,
        q: &[(&str, String)],
    ) -> Result<Value, ExchangeError> {
        let full = format!("{BROKERAGE}{path}");
        let jwt = coinbase_jwt(c, Some(&format!("GET {}{full}", self.coinbase_host()))).await?;
        let qs = crate::encode_query(q);
        let url = if qs.is_empty() {
            format!("{}{full}", self.coinbase_base)
        } else {
            format!("{}{full}?{qs}", self.coinbase_base)
        };
        let req = HttpRequest::get(url)
            .header("Authorization", format!("Bearer {jwt}"))
            .header("Accept", "application/json");
        let r = self.transport.send(req, Some(c)).await?;
        if r.status == 451 {
            return Err(ExchangeError::Restricted);
        }
        let v: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
        if !r.is_success() {
            let msg = [
                text(&v, "message"),
                text(&v, "error_details"),
                text(&v, "error"),
            ]
            .into_iter()
            .find(|m| !m.is_empty())
            .unwrap_or_else(|| format!("HTTP {}", r.status));
            return Err(ExchangeError::Refused(format!("Coinbase {msg}")));
        }
        if v.is_null() {
            return Err(ExchangeError::Network(format!(
                "Coinbase HTTP {}: not JSON",
                r.status
            )));
        }
        Ok(v)
    }

    pub async fn coinbase_check(&self, c: &dyn Keys) -> Result<KeyCheck, ExchangeError> {
        let v = self.coinbase_get(c, "/key_permissions", &[]).await?;
        Ok(coinbase_key_check(&v))
    }

    /// One product's details (public), cached for a few hours.
    pub async fn coinbase_product(&self, id: &str) -> Result<Product, ExchangeError> {
        let now = chrono::Utc::now().timestamp_millis();
        if let Some((at, p)) = self.cb_products.lock().expect("coinbase cache").get(id) {
            if now - at < PRODUCT_TTL_MS {
                return Ok(p.clone());
            }
        }
        if !safe(id) {
            return Err(ExchangeError::Refused(format!("bad product id {id}")));
        }
        let v = self
            .public_get(&format!(
                "{}{BROKERAGE}/market/products/{id}",
                self.coinbase_base
            ))
            .await?;
        if text(&v, "product_id").is_empty() {
            return Err(ExchangeError::Missing("Coinbase product"));
        }
        let p = coinbase_product(&v);
        self.cb_products
            .lock()
            .expect("coinbase cache")
            .insert(id.to_string(), (now, p.clone()));
        Ok(p)
    }

    /// Details of each product named.
    pub async fn coinbase_products(
        &self,
        ids: Vec<String>,
    ) -> Result<HashMap<String, Product>, ExchangeError> {
        let mut out = HashMap::new();
        for id in ids {
            let p = self.coinbase_product(&id).await?;
            out.insert(id, p);
        }
        Ok(out)
    }

    /// Every page of a cursor-paged list (`has_next` / `cursor`).
    async fn coinbase_pages(
        &self,
        c: &dyn Keys,
        path: &str,
        field: &str,
        q: &[(&str, String)],
        max_pages: usize,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut out = Vec::new();
        let mut cursor = String::new();
        for page in 0..max_pages {
            if page > 0 {
                crate::history::pause(110).await;
            }
            let mut qq = q.to_vec();
            if !cursor.is_empty() {
                qq.push(("cursor", cursor.clone()));
            }
            let v = self.coinbase_get(c, path, &qq).await?;
            let rows = v
                .get(field)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let n = rows.len();
            out.extend(rows);
            cursor = text(&v, "cursor");
            let more = v
                .get("has_next")
                .and_then(Value::as_bool)
                .unwrap_or(!cursor.is_empty());
            if !more || cursor.is_empty() || n == 0 {
                break;
            }
        }
        Ok(out)
    }

    pub async fn coinbase_view(
        &self,
        c: &dyn Keys,
        account: i64,
    ) -> Result<AccountView, ExchangeError> {
        let pos = self.coinbase_get(c, "/cfm/positions", &[]).await?;
        let list = pos
            .get("positions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let orders = self
            .coinbase_pages(
                c,
                "/orders/historical/batch",
                "orders",
                &[("order_status", "OPEN".into()), ("limit", "250".into())],
                10,
            )
            .await?;
        let products = self
            .coinbase_products(product_ids(list.iter().chain(orders.iter())))
            .await?;
        let positions = coinbase_positions(&list, &products, account);
        Ok(AccountView {
            stops: coinbase_stops(&orders, &positions, &products, account),
            orders: coinbase_orders(&orders, &products, account),
            positions,
        })
    }

    /// The total balance of the key's portfolio, USD.
    pub async fn coinbase_equity(&self, c: &dyn Keys) -> Result<Option<f64>, ExchangeError> {
        let perms = self.coinbase_get(c, "/key_permissions", &[]).await?;
        let uuid = text(&perms, "portfolio_uuid");
        if !safe(&uuid) {
            return Ok(None);
        }
        let v = self
            .coinbase_get(
                c,
                &format!("/portfolios/{uuid}"),
                &[("currency", "USD".into())],
            )
            .await?;
        Ok(v.pointer("/breakdown/portfolio_balances/total_balance")
            .map(|a| num(a, "value")))
    }

    /// Fills from `since_ms` on (all of them when `None`).
    pub async fn coinbase_fills(
        &self,
        c: &dyn Keys,
        since_ms: Option<i64>,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut q = vec![("limit", "100".to_string())];
        if let Some(t) = since_ms {
            q.push(("start_sequence_timestamp", rfc3339(t)));
        }
        self.coinbase_pages(c, "/orders/historical/fills", "fills", &q, 2000)
            .await
    }

    /// Reads the fills after the book's cursor and replays them.
    pub async fn coinbase_advance(
        &self,
        c: &dyn Keys,
        book: &mut Book,
        now_ms: i64,
    ) -> Result<Vec<Fill>, ExchangeError> {
        let since = (book.cursor_ms > 0).then_some(book.cursor_ms);
        let raw = self.coinbase_fills(c, since).await?;
        let products = self.coinbase_products(product_ids(raw.iter())).await?;
        Ok(book.apply(&raw, &products, now_ms))
    }

    /// Public candles of a product around a trade.
    pub async fn coinbase_trade_candles(
        &self,
        inst: &str,
        from_ms: i64,
        to_ms: i64,
        now_ms: i64,
    ) -> Result<Candles, ExchangeError> {
        if !safe(inst) || to_ms < from_ms {
            return Err(ExchangeError::Refused("bad instrument or range".into()));
        }
        let (_, start, end) = window(from_ms, to_ms, now_ms);
        let (bar, g) = GRANULARITY
            .iter()
            .copied()
            .find(|(b, _)| (end - start) / b <= 340)
            .unwrap_or(GRANULARITY[GRANULARITY.len() - 1]);
        let start = start.max(end - bar * 340);
        let v = self
            .public_get(&format!(
                "{}{BROKERAGE}/market/products/{inst}/candles?start={}&end={}&granularity={g}",
                self.coinbase_base,
                start / 1000,
                end / 1000
            ))
            .await?;
        Ok(Candles {
            source: "coinbase".into(),
            inst: inst.to_string(),
            bar_ms: bar,
            rows: coinbase_candle_rows(&v),
        })
    }
}

/// Events from one `user`-channel message. `products` gives contract sizes of the futures named.
pub fn coinbase_events(m: &Value, products: &HashMap<String, Product>) -> Vec<Event> {
    if text(m, "channel") != "user" {
        return Vec::new();
    }
    let ts = ms_of(&text(m, "timestamp"));
    let mut out = Vec::new();
    let mut algo = false;
    let mut changed = false;
    for ev in m
        .get("events")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if text(ev, "type") != "update" {
            continue;
        }
        for o in ev
            .get("orders")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let inst = text(o, "product_id");
            let p = product_of(products, &inst);
            let done = num(o, "cumulative_quantity");
            let status = match text(o, "status").as_str() {
                "OPEN" | "PENDING" if done > 0.0 => "partial",
                "OPEN" | "PENDING" => "new",
                "FILLED" => "filled",
                "CANCELLED" | "EXPIRED" | "FAILED" => "canceled",
                _ => "other",
            };
            let kind = match text(o, "order_type").as_str() {
                "STOP_LIMIT" => "stop".to_string(),
                t => t.to_ascii_lowercase(),
            };
            if status == "filled" && p.futures {
                changed = true;
            }
            if kind == "stop" && status != "filled" {
                algo = true;
                continue;
            }
            let cs = p.contract_size;
            out.push(Event::Order(OrderEvent {
                ts,
                inst,
                side: text(o, "order_side").to_ascii_lowercase(),
                status: status.into(),
                kind,
                px: num(o, "limit_price"),
                qty: (done + num(o, "leaves_quantity")) * cs,
                filled: done * cs,
                avg: num(o, "avg_price"),
                reduce_only: false,
                pnl: 0.0,
                liquidation: false,
                id: text(o, "order_id"),
            }));
        }
    }
    if algo {
        out.push(Event::AlgoChanged);
    }
    if changed {
        out.push(Event::AccountChanged);
    }
    out
}

/// The subscribe frame of a channel, with a fresh JWT.
pub async fn coinbase_subscribe(c: &dyn Keys, channel: &str) -> Result<String, ExchangeError> {
    let jwt = coinbase_jwt(c, None).await?;
    Ok(json!({"type": "subscribe", "channel": channel, "jwt": jwt}).to_string())
}

/// One Coinbase user-channel connection (with heartbeats). Returns when it drops; the caller reconnects.
pub async fn coinbase_stream(
    client: &Client,
    url: &str,
    c: &dyn Keys,
    tx: &mpsc::Sender<Event>,
) -> Result<(), StreamError> {
    let mut ws = timeout(Duration::from_secs(15), client.transport.ws(url))
        .await
        .map_err(|e| StreamError::Connect(e.to_string()))??;
    for ch in ["heartbeats", "user"] {
        ws.send(coinbase_subscribe(c, ch).await?).await?;
    }
    loop {
        match timeout(SILENCE, ws.recv()).await {
            Err(_) => return Ok(()),
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    if text(&v, "type") == "error" {
                        return Err(StreamError::Refused(format!(
                            "Coinbase stream: {}",
                            text(&v, "message")
                        )));
                    }
                    if text(&v, "channel") != "user" {
                        continue;
                    }
                    let ids: Vec<String> = v
                        .get("events")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .flat_map(|e| {
                            e.get("orders")
                                .and_then(Value::as_array)
                                .cloned()
                                .unwrap_or_default()
                        })
                        .map(|o| text(&o, "product_id"))
                        .filter(|p| p.ends_with("-CDE"))
                        .collect();
                    let products = client.coinbase_products(ids).await?;
                    for e in coinbase_events(&v, &products) {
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
