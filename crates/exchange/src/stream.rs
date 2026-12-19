//! Private WebSocket streams (read-only: order and risk events of the account itself).
//! Each function runs one connection until it drops; the caller reconnects.

use crate::history::{num, text, BinanceFutures};
use crate::{Client, ExchangeError, Keys, WsFrame, PASSPHRASE};
use base64::Engine;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{timeout, Instant};

pub const OKX_PRIVATE: &str = "wss://ws.okx.com/ws/v5/private";
/// Algo (stop / take-profit) order channels live on the business endpoint.
pub const OKX_BUSINESS: &str = "wss://ws.okx.com/ws/v5/business";
const BINANCE_PM: &str = "wss://fstream.binance.com/pm/ws/";
const BINANCE_UM: &str = "wss://fstream.binance.com/ws/";

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Order(OrderEvent),
    /// A stop or take-profit order changed: positions and stops should be read again.
    AlgoChanged,
    /// OKX warns that a position is near liquidation.
    NearLiquidation {
        inst: String,
        mark: f64,
        liq: f64,
    },
    /// Binance Portfolio Margin account risk level (MARGIN_CALL, REDUCE_ONLY, ...).
    RiskLevel(String),
    /// Balances or positions changed.
    AccountChanged,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OrderEvent {
    pub ts: i64,
    pub inst: String,
    /// "buy" or "sell".
    pub side: String,
    /// new, partial, filled, canceled, other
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

#[derive(Debug, thiserror::Error)]
pub enum StreamError {
    #[error("connection: {0}")]
    Connect(String),
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Exchange(#[from] ExchangeError),
    #[error("the receiver is gone")]
    Closed,
}

/// The text of a frame ("" for others).
pub(crate) fn frame_text(f: WsFrame) -> String {
    match f {
        WsFrame::Text(t) => t,
        _ => String::new(),
    }
}

fn ws_err(e: impl std::fmt::Display) -> StreamError {
    StreamError::Connect(e.to_string())
}

pub fn okx_order_event(o: &Value) -> OrderEvent {
    let status = match text(o, "state").as_str() {
        "live" => "new",
        "partially_filled" => "partial",
        "filled" => "filled",
        "canceled" | "mmp_canceled" => "canceled",
        _ => "other",
    };
    OrderEvent {
        ts: text(o, "uTime").parse().unwrap_or(0),
        inst: text(o, "instId"),
        side: text(o, "side"),
        status: status.into(),
        kind: text(o, "ordType"),
        px: num(o, "px"),
        qty: num(o, "sz"),
        filled: num(o, "accFillSz"),
        avg: num(o, "avgPx"),
        reduce_only: text(o, "reduceOnly") == "true",
        pnl: num(o, "pnl"),
        liquidation: matches!(
            text(o, "category").as_str(),
            "full_liquidation" | "partial_liquidation" | "adl"
        ),
        id: text(o, "ordId"),
    }
}

pub fn binance_order_event(o: &Value, ts: i64) -> OrderEvent {
    let status = match text(o, "X").as_str() {
        "NEW" => "new",
        "PARTIALLY_FILLED" => "partial",
        "FILLED" => "filled",
        "CANCELED" | "EXPIRED" => "canceled",
        _ => "other",
    };
    OrderEvent {
        ts,
        inst: text(o, "s"),
        side: text(o, "S").to_lowercase(),
        status: status.into(),
        kind: text(o, "o"),
        px: num(o, "p"),
        qty: num(o, "q"),
        filled: num(o, "z"),
        avg: num(o, "ap"),
        reduce_only: text(o, "R") == "true",
        pnl: num(o, "rp"),
        liquidation: text(o, "o") == "LIQUIDATION" || text(o, "c").starts_with("autoclose-"),
        id: text(o, "i"),
    }
}

/// Turn one OKX push into events.
pub fn okx_events(m: &Value) -> Vec<Event> {
    let ch = m.get("arg").map(|a| text(a, "channel")).unwrap_or_default();
    let data = match m.get("data") {
        Some(Value::Array(d)) => d.as_slice(),
        _ => return Vec::new(),
    };
    data.iter()
        .filter_map(|o| match ch.as_str() {
            "orders" => Some(Event::Order(okx_order_event(o))),
            "orders-algo" | "algo-advance" => Some(Event::AlgoChanged),
            "liquidation-warning" => Some(Event::NearLiquidation {
                inst: text(o, "instId"),
                mark: num(o, "markPx"),
                liq: num(o, "liqPx"),
            }),
            _ => None,
        })
        .collect()
}

/// Turn one Binance user-data message into events.
pub fn binance_events(m: &Value) -> Result<Vec<Event>, StreamError> {
    Ok(match text(m, "e").as_str() {
        "ORDER_TRADE_UPDATE" => {
            let ts = [text(m, "T"), text(m, "E")]
                .iter()
                .find_map(|s| s.parse().ok())
                .unwrap_or(0);
            m.get("o")
                .map(|o| vec![Event::Order(binance_order_event(o, ts))])
                .unwrap_or_default()
        }
        "CONDITIONAL_ORDER_TRADE_UPDATE" | "ALGO_UPDATE" => vec![Event::AlgoChanged],
        "riskLevelChange" => vec![Event::RiskLevel(text(m, "s"))],
        "ACCOUNT_UPDATE" => vec![Event::AccountChanged],
        "listenKeyExpired" => return Err(StreamError::Refused("listen key expired".into())),
        _ => Vec::new(),
    })
}

/// One OKX connection (`url` is OKX_PRIVATE or OKX_BUSINESS). Returns when it drops.
pub async fn okx(
    client: &Client,
    c: &dyn Keys,
    url: &str,
    tx: &mpsc::Sender<Event>,
) -> Result<(), StreamError> {
    let mut ws = timeout(Duration::from_secs(15), client.transport.ws(url))
        .await
        .map_err(|e| StreamError::Connect(e.to_string()))??;
    let ts = chrono::Utc::now().timestamp().to_string();
    let mac = c
        .hmac_sha256(format!("{ts}GET{}", concat!("/users", "/self/verify")).as_bytes())
        .await?;
    let login = json!({"op": "login", "args": [{
        "apiKey": c.key(), "passphrase": PASSPHRASE, "timestamp": ts,
        "sign": base64::engine::general_purpose::STANDARD.encode(mac),
    }]});
    ws.send_login(login.to_string(), c).await?;
    // Notices (e.g. code 64010 about an address change) may arrive before the login reply.
    let mut ok = false;
    for _ in 0..5 {
        let Some(m) = timeout(Duration::from_secs(15), ws.recv())
            .await
            .map_err(ws_err)?
        else {
            break;
        };
        let m = m?;
        let Ok(v) = serde_json::from_str::<Value>(&frame_text(m)) else {
            continue;
        };
        let ev = text(&v, "event");
        let code = text(&v, "code");
        if (ev == "login" || ev == "error") && code != "64010" {
            if ev == "login" && code == "0" {
                ok = true;
                break;
            }
            return Err(StreamError::Refused(format!(
                "OKX login: {code} {}",
                text(&v, "msg")
            )));
        }
    }
    if !ok {
        return Err(StreamError::Refused("OKX login: no reply".into()));
    }
    let channels = if url == OKX_BUSINESS {
        json!([{"channel": "orders-algo", "instType": "ANY"}, {"channel": "algo-advance", "instType": "ANY"}])
    } else {
        json!([{"channel": "orders", "instType": "ANY"}, {"channel": "liquidation-warning", "instType": "ANY"}])
    };
    ws.send(json!({"op": "subscribe", "args": channels}).to_string())
        .await?;
    loop {
        match timeout(Duration::from_secs(25), ws.recv()).await {
            Err(_) => ws.send("ping".into()).await?,
            Ok(None) => return Ok(()),
            Ok(Some(m)) => {
                let m = m?;
                let WsFrame::Text(t) = m else { continue };
                if t.as_str() == "pong" {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(t.as_str()) else {
                    continue;
                };
                if text(&v, "event") == "error" {
                    return Err(StreamError::Refused(format!(
                        "OKX stream: {} {}",
                        text(&v, "code"),
                        text(&v, "msg")
                    )));
                }
                for e in okx_events(&v) {
                    tx.send(e).await.map_err(|_| StreamError::Closed)?;
                }
            }
        }
    }
}

/// One Binance user-data connection. Returns when it drops.
pub async fn binance(
    client: &Client,
    c: &dyn Keys,
    v: BinanceFutures,
    tx: &mpsc::Sender<Event>,
) -> Result<(), StreamError> {
    let key = client.binance_listen_key(c, v, false).await?;
    let base = match v {
        BinanceFutures::PortfolioMargin => BINANCE_PM,
        BinanceFutures::UsdM => BINANCE_UM,
    };
    let mut ws = timeout(
        Duration::from_secs(15),
        client.transport.ws(&format!("{base}{key}")),
    )
    .await
    .map_err(|e| StreamError::Connect(e.to_string()))??;
    let mut renew_at = Instant::now() + Duration::from_secs(30 * 60);
    loop {
        if Instant::now() >= renew_at {
            client.binance_listen_key(c, v, true).await?;
            renew_at = Instant::now() + Duration::from_secs(30 * 60);
        }
        match timeout(Duration::from_secs(60), ws.recv()).await {
            Err(_) => continue,
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    let Ok(m) = serde_json::from_str::<Value>(t.as_str()) else {
                        continue;
                    };
                    for e in binance_events(&m)? {
                        tx.send(e).await.map_err(|_| StreamError::Closed)?;
                    }
                }
                WsFrame::Ping(p) => ws.pong(p).await?,
                WsFrame::Close => return Ok(()),
                _ => {}
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn okx_order_push() {
        let m = json!({"arg": {"channel": "orders", "instType": "ANY"}, "data": [{
            "instId": "BTC-USDT-SWAP", "side": "sell", "state": "filled", "ordType": "market", "px": "", "sz": "3",
            "accFillSz": "3", "avgPx": "45000.5", "reduceOnly": "true", "pnl": "-12.5", "category": "normal",
            "ordId": "77", "uTime": "1700000000000"}]});
        let e = okx_events(&m);
        let Event::Order(o) = &e[0] else { panic!() };
        assert_eq!(
            (o.status.as_str(), o.filled, o.reduce_only, o.liquidation),
            ("filled", 3.0, true, false)
        );
        assert_eq!(o.ts, 1_700_000_000_000);
    }

    #[test]
    fn binance_liquidation_and_risk() {
        let m = json!({"e": "ORDER_TRADE_UPDATE", "T": 1700000000000i64, "o": {
            "s": "ETHUSDT", "S": "SELL", "X": "FILLED", "o": "LIQUIDATION", "p": "0", "q": "1", "z": "1", "ap": "1800",
            "R": true, "rp": "-90", "c": "autoclose-1", "i": 5}});
        let e = binance_events(&m).unwrap();
        let Event::Order(o) = &e[0] else { panic!() };
        assert!(o.liquidation && o.reduce_only);
        assert_eq!(o.id, "5");
        assert_eq!(
            binance_events(&json!({"e": "riskLevelChange", "s": "MARGIN_CALL"})).unwrap(),
            vec![Event::RiskLevel("MARGIN_CALL".into())]
        );
        assert!(binance_events(&json!({"e": "listenKeyExpired"})).is_err());
    }
}
