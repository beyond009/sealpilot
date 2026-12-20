//! Kraken's Unified WebSocket (`wss://uws.kraken.com/v2/private`), which replaces the Derivatives WebSocket
//! (`wss://futures.kraken.com/ws/v1`) on 1 March 2027 (docs.kraken.com, change log of 12 November 2026, and
//! "Derivatives WebSocket" guide, "Deprecation and Unified WebSocket").
//!
//! The Unified WebSocket does not take Derivatives API keys or the signed challenge. A private connection
//! needs a token from the Spot REST API (`POST https://api.kraken.com/0/private/GetWebSocketsToken`), signed
//! with a Kraken API key (created under Settings → API on kraken.com) that has "WebSocket interface" on. That
//! key is stored beside the Derivatives key as `ws_key` / `ws_secret` and signed by the vault like it.
//!
//! Spot REST signing (docs.kraken.com, "Spot REST Authentication"): `API-Sign` is
//! base64(HMAC-SHA-512(base64-decode(secret), path + SHA-256(nonce + postData))).
//!
//! The stream subscribes to the private `executions` channel with `asset_class: derivatives`: order acks,
//! amends, cancels and fills (with `liquidated`), in the Spot WebSocket v2 format (`method` / `channel` /
//! `type` / `data`, RFC 3339 times).

use super::{b64, kraken_inst, ms_of, nonce, order_kind};
use crate::history::{num, text};
use crate::stream::{Event, OrderEvent, StreamError};
use crate::{Client, ExchangeError, HttpRequest, KeyCheck, KeyProblem, Keys, ProblemCode, WsFrame};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{timeout, Instant};

/// The private endpoint of the Unified WebSocket.
pub const KRAKEN_UWS: &str = "wss://uws.kraken.com/v2/private";
/// The last moment the Derivatives WebSocket is served: 2027-03-01T00:00:00Z.
pub const LEGACY_WS_END_MS: i64 = 1_803_859_200_000;
/// The account kind of a Kraken account that also has a WebSocket key (it streams over the Unified
/// WebSocket); a Derivatives key alone is `kraken`.
pub const KIND_UWS: &str = "kraken_uws";
/// The venue of key problems of the WebSocket key (its advice names kraken.com's permissions).
pub const WS_VENUE: &str = "kraken_ws";
const TOKEN_PATH: &str = "/0/private/GetWebSocketsToken";
const ADD_ORDER_PATH: &str = "/0/private/AddOrder";
const WITHDRAW_ADDRESSES_PATH: &str = "/0/private/WithdrawAddresses";
/// The Unified WebSocket wants a `ping` at least every 60 s.
const PING_EVERY: Duration = Duration::from_secs(30);

/// The bytes the vault signs for a Spot REST request: `path` followed by SHA-256(nonce + postData).
pub fn kraken_spot_message(path: &str, nonce: &str, post_data: &str) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(nonce.as_bytes());
    h.update(post_data.as_bytes());
    let mut m = path.as_bytes().to_vec();
    m.extend_from_slice(&h.finalize());
    m
}

/// Whether a Spot REST refusal is the missing-permission one (`EGeneral:Permission denied`).
fn permission_denied(e: &ExchangeError) -> bool {
    matches!(e, ExchangeError::Refused(m) if m.contains("EGeneral:Permission denied"))
}

/// The key check of a WebSocket key. Kraken's Spot API cannot list a key's permissions, so each one is
/// probed: the token must be issued (WebSocket interface on); a validate-only order (`validate=true`, which
/// never reaches the matching engine) and the withdrawal address list must both be refused with
/// `EGeneral:Permission denied`. Any other answer counts as the permission being on.
pub fn kraken_ws_key_check(
    token: &Result<String, ExchangeError>,
    order: &Result<Value, ExchangeError>,
    withdraw: &Result<Value, ExchangeError>,
) -> KeyCheck {
    let mut problems = Vec::new();
    if let Err(e) = token {
        problems.push(KeyProblem::with(
            WS_VENUE,
            ProblemCode::CannotRead,
            e.to_string(),
        ));
    }
    if !matches!(order, Err(e) if permission_denied(e)) {
        problems.push(KeyProblem::with(
            WS_VENUE,
            ProblemCode::CanTrade,
            "Orders and trades: Create & modify orders",
        ));
    }
    if !matches!(withdraw, Err(e) if permission_denied(e)) {
        problems.push(KeyProblem::with(
            WS_VENUE,
            ProblemCode::CanWithdraw,
            "Funds: Withdraw",
        ));
    }
    KeyCheck {
        read_only: problems.is_empty(),
        problems,
        account_kind: KIND_UWS.into(),
        ip_restricted: None,
    }
}

impl Client {
    /// A signed, form-encoded POST of Kraken's Spot REST API: the `result` of its answer.
    pub async fn kraken_spot_post(
        &self,
        c: &dyn Keys,
        path: &str,
        params: &[(&str, String)],
    ) -> Result<Value, ExchangeError> {
        let n = nonce();
        let mut q: Vec<(&str, String)> = vec![("nonce", n.clone())];
        q.extend(params.iter().cloned());
        let post = crate::encode_query(&q);
        let sign = b64(&c
            .hmac_sha512_b64key(&kraken_spot_message(path, &n, &post))
            .await?);
        let mut req = HttpRequest::new("POST", format!("{}{path}", self.kraken_spot_base))
            .header("API-Key", c.key())
            .header("API-Sign", sign)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "application/json");
        req.body = Some(post.into_bytes());
        let r = self.transport.send(req, Some(c)).await?;
        if r.status == 451 {
            return Err(ExchangeError::Restricted);
        }
        let v: Value = serde_json::from_slice(&r.body)
            .map_err(|_| ExchangeError::Refused(format!("Kraken HTTP {}", r.status)))?;
        let errors: Vec<String> = v
            .get("error")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|e| e.as_str().map(str::to_string))
            .collect();
        if !errors.is_empty() {
            return Err(ExchangeError::Refused(format!(
                "Kraken {}",
                errors.join(", ")
            )));
        }
        if !r.is_success() {
            return Err(ExchangeError::Refused(format!("Kraken HTTP {}", r.status)));
        }
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    }

    /// A token for the Unified WebSocket's private channels (valid for 15 minutes until it is used).
    pub async fn kraken_ws_token(&self, c: &dyn Keys) -> Result<String, ExchangeError> {
        let r = self.kraken_spot_post(c, TOKEN_PATH, &[]).await?;
        let t = text(&r, "token");
        if t.is_empty() {
            return Err(ExchangeError::Missing("token"));
        }
        Ok(t)
    }

    /// The key check of a WebSocket key ([`kraken_ws_key_check`]).
    pub async fn kraken_ws_check(&self, c: &dyn Keys) -> Result<KeyCheck, ExchangeError> {
        let token = self.kraken_ws_token(c).await;
        if let Err(e @ (ExchangeError::Network(_) | ExchangeError::Restricted)) = &token {
            return Err(ExchangeError::Network(e.to_string()));
        }
        // A tiny limit buy far below the market, validated only: never placed.
        let order = self
            .kraken_spot_post(
                c,
                ADD_ORDER_PATH,
                &[
                    ("ordertype", "limit".into()),
                    ("type", "buy".into()),
                    ("volume", "0.0001".into()),
                    ("pair", "XBTUSD".into()),
                    ("price", "1".into()),
                    ("validate", "true".into()),
                ],
            )
            .await;
        let withdraw = self.kraken_spot_post(c, WITHDRAW_ADDRESSES_PATH, &[]).await;
        for r in [&order, &withdraw] {
            if let Err(e @ (ExchangeError::Network(_) | ExchangeError::Restricted)) = r {
                return Err(ExchangeError::Network(e.to_string()));
            }
        }
        Ok(kraken_ws_key_check(&token, &order, &withdraw))
    }
}

/// The subscribe request of the `executions` channel for derivatives. Open orders come in the snapshot (to
/// describe later updates); past fills do not.
pub fn kraken_uws_subscribe(token: &str) -> String {
    json!({
        "method": "subscribe",
        "params": {
            "channel": "executions",
            "asset_class": "derivatives",
            "token": token,
            "snap_orders": true,
            "snap_trades": false,
        },
        "req_id": 1,
    })
    .to_string()
}

/// The open orders a Unified WebSocket connection knows, by order id: updates may carry only what changed.
pub type ExecBook = HashMap<String, Value>;

/// `exec_type` / `order_status` as the monitor's order status.
fn uws_status(exec_type: &str, order_status: &str) -> &'static str {
    match (exec_type, order_status) {
        (_, "filled") => "filled",
        (_, "partially_filled") | ("trade", _) => "partial",
        ("new", _) => "new",
        ("canceled" | "expired", _) | (_, "canceled" | "expired") => "canceled",
        _ => "other",
    }
}

/// The Unified WebSocket's `order_type` in the words of [`order_kind`].
fn uws_kind(t: &str) -> &'static str {
    match t {
        "stop-loss" | "stop-loss-limit" => "stop",
        "take-profit" | "take-profit-limit" => "take_profit",
        "trailing-stop" | "trailing-stop-limit" => "trailing_stop",
        other => order_kind(other),
    }
}

/// Merges an update into what the book knows of the order (an update sends the changed fields).
fn merged(book: &ExecBook, e: &Value) -> Value {
    let mut o = book
        .get(&text(e, "order_id"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    if let (Some(o), Some(e)) = (o.as_object_mut(), e.as_object()) {
        for (k, v) in e {
            o.insert(k.clone(), v.clone());
        }
    }
    o
}

fn uws_order_event(o: &Value, status: &str) -> OrderEvent {
    let liquidation = o
        .get("liquidated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let order_qty = num(o, "order_qty");
    let cum = num(o, "cum_qty");
    let trade_qty = num(o, "last_qty");
    OrderEvent {
        ts: ms_of(&text(o, "timestamp")),
        inst: kraken_inst(&text(o, "symbol")),
        side: if text(o, "side") == "sell" {
            "sell"
        } else {
            "buy"
        }
        .into(),
        status: status.into(),
        kind: if liquidation {
            "liquidation".into()
        } else {
            uws_kind(&text(o, "order_type")).into()
        },
        px: if o.get("limit_price").is_some() {
            num(o, "limit_price")
        } else {
            num(o, "last_price")
        },
        qty: if order_qty > 0.0 {
            order_qty
        } else {
            cum.max(trade_qty)
        },
        filled: if liquidation && trade_qty > 0.0 {
            trade_qty
        } else {
            cum
        },
        avg: if o.get("avg_price").is_some() {
            num(o, "avg_price")
        } else {
            num(o, "last_price")
        },
        reduce_only: liquidation
            || o.get("reduce_only")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        pnl: 0.0,
        liquidation,
        id: text(o, "order_id"),
    }
}

/// Events from one Unified WebSocket message.
pub fn kraken_uws_events(m: &Value, book: &mut ExecBook) -> Vec<Event> {
    if text(m, "channel") != "executions" {
        return Vec::new();
    }
    let data = m
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if text(m, "type") == "snapshot" {
        // Open orders (and, if asked, past fills): the state, not news.
        book.clear();
        for e in &data {
            if !matches!(
                text(e, "order_status").as_str(),
                "filled" | "canceled" | "expired"
            ) && !text(e, "order_id").is_empty()
            {
                book.insert(text(e, "order_id"), e.clone());
            }
        }
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut traded = false;
    for e in &data {
        let id = text(e, "order_id");
        let known = book.contains_key(&id);
        let o = merged(book, e);
        let exec_type = text(e, "exec_type");
        let status = uws_status(&exec_type, &text(&o, "order_status"));
        if matches!(status, "filled" | "canceled") {
            book.remove(&id);
        } else if !id.is_empty() {
            book.insert(id.clone(), o.clone());
        }
        if exec_type == "trade" {
            traded = true;
        }
        if text(&o, "symbol").is_empty() && !known {
            // An order the connection never saw: read the stops and orders again.
            out.push(Event::AlgoChanged);
            continue;
        }
        let liquidation = o
            .get("liquidated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        match uws_kind(&text(&o, "order_type")) {
            "stop" | "take_profit" | "trailing_stop" if status != "filled" && !liquidation => {
                if exec_type == "trade" {
                    out.push(Event::Order(uws_order_event(&o, status)));
                } else {
                    out.push(Event::AlgoChanged);
                }
            }
            _ if matches!(
                exec_type.as_str(),
                "amended" | "restated" | "status" | "iceberg_refill"
            ) =>
            {
                out.push(Event::Order(uws_order_event(&o, "other")))
            }
            _ => out.push(Event::Order(uws_order_event(&o, status))),
        }
    }
    out.dedup_by(|a, b| *a == Event::AlgoChanged && *b == Event::AlgoChanged);
    if traded {
        out.push(Event::AccountChanged);
    }
    out
}

/// One Unified WebSocket connection: token, `executions` for derivatives, pings. Returns when it drops; the
/// caller reconnects (with a fresh token).
pub async fn kraken_uws_stream(
    client: &Client,
    url: &str,
    ws_keys: &dyn Keys,
    tx: &mpsc::Sender<Event>,
) -> Result<(), StreamError> {
    let token = client.kraken_ws_token(ws_keys).await.map_err(|e| match e {
        ExchangeError::Refused(m) => StreamError::Refused(format!("Kraken WebSocket token: {m}")),
        other => StreamError::Exchange(other),
    })?;
    let mut ws = timeout(Duration::from_secs(15), client.transport.ws(url))
        .await
        .map_err(|e| StreamError::Connect(e.to_string()))??;
    ws.send(kraken_uws_subscribe(&token)).await?;
    let mut book = ExecBook::new();
    let mut last_ping = Instant::now();
    let mut req_id = 1u64;
    loop {
        if last_ping.elapsed() >= PING_EVERY {
            req_id += 1;
            ws.send(json!({"method": "ping", "req_id": req_id}).to_string())
                .await?;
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
                    // A refused request: `{"method": "subscribe", "success": false, "error": "…"}`.
                    if v.get("success").and_then(Value::as_bool) == Some(false) {
                        return Err(StreamError::Refused(format!(
                            "Kraken stream: {} {}",
                            text(&v, "method"),
                            text(&v, "error")
                        )));
                    }
                    for e in kraken_uws_events(&v, &mut book) {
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
