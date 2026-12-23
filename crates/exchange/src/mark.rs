//! Public mark-price WebSocket streams (market data only, no keys).
//! Each function keeps one connection open until it drops; the caller reconnects.

use crate::history::{num, text};
use crate::stream::StreamError;
use crate::{Client, WsFrame};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::timeout;

pub const OKX_PUBLIC_WS: &str = "wss://ws.okx.com/ws/v5/public";
pub const BINANCE_MARK_WS: &str = "wss://fstream.binance.com/stream?streams=";
pub const BYBIT_PUBLIC_LINEAR_WS: &str = "wss://stream.bybit.com/v5/public/linear";
pub const HL_PUBLIC_WS: &str = "wss://api.hyperliquid.xyz/ws";
pub const BITGET_PUBLIC_WS: &str = "wss://ws.bitget.com/v2/ws/public";
pub const GATE_PUBLIC_WS: &str = "wss://fx-ws.gateio.ws/v4/ws/usdt";
pub const DERIBIT_PUBLIC_WS: &str = "wss://www.deribit.com/ws/api/v2";
pub const KRAKEN_PUBLIC_WS: &str = "wss://futures.kraken.com/ws/v1";
pub const COINBASE_PUBLIC_WS: &str = "wss://advanced-trade-ws.coinbase.com";

#[derive(Debug, Clone, PartialEq)]
pub struct MarkTick {
    pub inst: String,
    pub mark: f64,
}

fn valid_tick(inst: String, mark: f64) -> Option<MarkTick> {
    if inst.is_empty() || !mark.is_finite() || mark <= 0.0 {
        None
    } else {
        Some(MarkTick { inst, mark })
    }
}

fn is_option_inst(inst: &str) -> bool {
    inst.ends_with("-C") || inst.ends_with("-P")
}

async fn send_ticks(tx: &mpsc::Sender<MarkTick>, ticks: Vec<MarkTick>) -> Result<(), StreamError> {
    for t in ticks {
        tx.send(t).await.map_err(|_| StreamError::Closed)?;
    }
    Ok(())
}

// ------------------------------------------------------------------ parsers

/// OKX `mark-price` push: `{"arg":{"channel":"mark-price"},"data":[{"instId":"BTC-USDT-SWAP","markPx":"..."}]}`.
pub fn parse_okx_mark(v: &Value) -> Vec<MarkTick> {
    let ch = v.get("arg").map(|a| text(a, "channel")).unwrap_or_default();
    if ch != "mark-price" {
        return Vec::new();
    }
    let Some(data) = v.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    data.iter()
        .filter_map(|d| valid_tick(text(d, "instId"), num(d, "markPx")))
        .collect()
}

/// Binance Futures combined stream `markPriceUpdate`: `{"stream":"...","data":{"e":"markPriceUpdate","s":"BTCUSDT","p":"..."}}`.
pub fn parse_binance_mark(v: &Value) -> Vec<MarkTick> {
    let data = v.get("data").unwrap_or(v);
    if text(data, "e") != "markPriceUpdate" {
        return Vec::new();
    }
    valid_tick(text(data, "s"), num(data, "p"))
        .into_iter()
        .collect()
}

/// Bybit `tickers.<inst>` snapshot or delta: ignores deltas without a positive `markPrice`.
pub fn parse_bybit_mark(v: &Value) -> Vec<MarkTick> {
    let topic = text(v, "topic");
    let Some(suffix) = topic.strip_prefix("tickers.") else {
        return Vec::new();
    };
    let Some(data) = v.get("data") else {
        return Vec::new();
    };
    let sym = {
        let s = text(data, "symbol");
        if s.is_empty() {
            suffix.to_string()
        } else {
            s
        }
    };
    valid_tick(sym, num(data, "markPrice"))
        .into_iter()
        .collect()
}

/// Hyperliquid `activeAssetCtx`: `{"channel":"activeAssetCtx","data":{"coin":"BTC","ctx":{"markPx":"..."}}}`.
pub fn parse_hl_mark(v: &Value) -> Vec<MarkTick> {
    if text(v, "channel") != "activeAssetCtx" {
        return Vec::new();
    }
    let Some(data) = v.get("data") else {
        return Vec::new();
    };
    let Some(ctx) = data.get("ctx") else {
        return Vec::new();
    };
    valid_tick(text(data, "coin"), num(ctx, "markPx"))
        .into_iter()
        .collect()
}

/// Bitget v2 `ticker`: uses `markPrice`, falling back to `lastPr` when `markPrice` is absent/zero.
pub fn parse_bitget_mark(v: &Value) -> Vec<MarkTick> {
    let ch = v.get("arg").map(|a| text(a, "channel")).unwrap_or_default();
    if ch != "ticker" {
        return Vec::new();
    }
    let Some(data) = v.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    data.iter()
        .filter_map(|d| {
            let mp = num(d, "markPrice");
            let px = if mp.is_finite() && mp > 0.0 {
                mp
            } else {
                num(d, "lastPr")
            };
            valid_tick(text(d, "instId"), px)
        })
        .collect()
}

/// Gate `futures.tickers` update: `{"channel":"futures.tickers","event":"update","result":[{"contract":"BTC_USDT","mark_price":"..."}]}`.
pub fn parse_gate_mark(v: &Value) -> Vec<MarkTick> {
    if text(v, "channel") != "futures.tickers" || text(v, "event") != "update" {
        return Vec::new();
    }
    let Some(rows) = v.get("result").and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|r| valid_tick(text(r, "contract"), num(r, "mark_price")))
        .collect()
}

/// Deribit `ticker.<inst>.100ms` subscription notification (options skipped).
pub fn parse_deribit_mark(v: &Value) -> Vec<MarkTick> {
    let Some(data) = v.get("params").and_then(|p| p.get("data")) else {
        return Vec::new();
    };
    let inst = text(data, "instrument_name");
    if is_option_inst(&inst) {
        return Vec::new();
    }
    valid_tick(inst, num(data, "mark_price"))
        .into_iter()
        .collect()
}

/// Kraken Futures `ticker` feed: `{"feed":"ticker","product_id":"PF_XBTUSD","markPrice":...}`.
pub fn parse_kraken_mark(v: &Value) -> Vec<MarkTick> {
    if text(v, "feed") != "ticker" {
        return Vec::new();
    }
    valid_tick(text(v, "product_id"), num(v, "markPrice"))
        .into_iter()
        .collect()
}

/// Coinbase Advanced Trade public `ticker` channel:
/// `{"channel":"ticker","events":[{"tickers":[{"product_id":"BTC-USD","price":"..."}]}]}`.
pub fn parse_coinbase_mark(v: &Value) -> Vec<MarkTick> {
    if text(v, "channel") != "ticker" {
        return Vec::new();
    }
    let Some(events) = v.get("events").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ev in events {
        let Some(tickers) = ev.get("tickers").and_then(Value::as_array) else {
            continue;
        };
        for t in tickers {
            if let Some(tick) = valid_tick(text(t, "product_id"), num(t, "price")) {
                out.push(tick);
            }
        }
    }
    out
}

// ------------------------------------------------------------------ streams

pub async fn okx_mark_stream(
    client: &Client,
    insts: &[String],
    tx: &mpsc::Sender<MarkTick>,
) -> Result<(), StreamError> {
    if insts.is_empty() {
        return Ok(());
    }
    let mut ws = timeout(Duration::from_secs(15), client.transport.ws(OKX_PUBLIC_WS))
        .await
        .map_err(|e| StreamError::Connect(e.to_string()))??;
    let args: Vec<Value> = insts
        .iter()
        .map(|i| json!({"channel": "mark-price", "instId": i}))
        .collect();
    ws.send(json!({"op": "subscribe", "args": args}).to_string())
        .await?;
    loop {
        match timeout(Duration::from_secs(25), ws.recv()).await {
            Err(_) => ws.send("ping".into()).await?,
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    if t == "pong" {
                        continue;
                    }
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    if text(&v, "event") == "error" {
                        return Err(StreamError::Refused(format!(
                            "OKX mark stream: {} {}",
                            text(&v, "code"),
                            text(&v, "msg")
                        )));
                    }
                    send_ticks(tx, parse_okx_mark(&v)).await?;
                }
                WsFrame::Ping(p) => ws.pong(p).await?,
                WsFrame::Close => return Ok(()),
                _ => {}
            },
        }
    }
}

pub async fn binance_mark_stream(
    client: &Client,
    insts: &[String],
    tx: &mpsc::Sender<MarkTick>,
) -> Result<(), StreamError> {
    if insts.is_empty() {
        return Ok(());
    }
    let streams = insts
        .iter()
        .map(|i| format!("{}@markPrice@1s", i.to_ascii_lowercase()))
        .collect::<Vec<_>>()
        .join("/");
    let url = format!("{BINANCE_MARK_WS}{streams}");
    let mut ws = timeout(Duration::from_secs(15), client.transport.ws(&url))
        .await
        .map_err(|e| StreamError::Connect(e.to_string()))??;
    loop {
        match timeout(Duration::from_secs(60), ws.recv()).await {
            Err(_) => continue,
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    send_ticks(tx, parse_binance_mark(&v)).await?;
                }
                WsFrame::Ping(p) => ws.pong(p).await?,
                WsFrame::Close => return Ok(()),
                _ => {}
            },
        }
    }
}

pub async fn bybit_mark_stream(
    client: &Client,
    insts: &[String],
    tx: &mpsc::Sender<MarkTick>,
) -> Result<(), StreamError> {
    if insts.is_empty() {
        return Ok(());
    }
    let mut ws = timeout(
        Duration::from_secs(15),
        client.transport.ws(BYBIT_PUBLIC_LINEAR_WS),
    )
    .await
    .map_err(|e| StreamError::Connect(e.to_string()))??;
    let args: Vec<String> = insts.iter().map(|i| format!("tickers.{i}")).collect();
    ws.send(json!({"op": "subscribe", "args": args}).to_string())
        .await?;
    loop {
        match timeout(Duration::from_secs(20), ws.recv()).await {
            Err(_) => ws.send(json!({"op": "ping"}).to_string()).await?,
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    send_ticks(tx, parse_bybit_mark(&v)).await?;
                }
                WsFrame::Ping(p) => ws.pong(p).await?,
                WsFrame::Close => return Ok(()),
                _ => {}
            },
        }
    }
}

pub async fn hl_mark_stream(
    client: &Client,
    insts: &[String],
    tx: &mpsc::Sender<MarkTick>,
) -> Result<(), StreamError> {
    if insts.is_empty() {
        return Ok(());
    }
    let mut ws = timeout(Duration::from_secs(15), client.transport.ws(HL_PUBLIC_WS))
        .await
        .map_err(|e| StreamError::Connect(e.to_string()))??;
    for i in insts {
        let sub = json!({
            "method": "subscribe",
            "subscription": {"type": "activeAssetCtx", "coin": i}
        });
        ws.send(sub.to_string()).await?;
    }
    loop {
        match timeout(Duration::from_secs(30), ws.recv()).await {
            Err(_) => ws.send(json!({"method": "ping"}).to_string()).await?,
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    if text(&v, "channel") == "error" {
                        return Err(StreamError::Refused(format!(
                            "Hyperliquid mark stream: {}",
                            text(&v, "data")
                        )));
                    }
                    send_ticks(tx, parse_hl_mark(&v)).await?;
                }
                WsFrame::Ping(p) => ws.pong(p).await?,
                WsFrame::Close => return Ok(()),
                _ => {}
            },
        }
    }
}

pub async fn bitget_mark_stream(
    client: &Client,
    insts: &[String],
    tx: &mpsc::Sender<MarkTick>,
) -> Result<(), StreamError> {
    if insts.is_empty() {
        return Ok(());
    }
    let mut ws = timeout(
        Duration::from_secs(15),
        client.transport.ws(BITGET_PUBLIC_WS),
    )
    .await
    .map_err(|e| StreamError::Connect(e.to_string()))??;
    let args: Vec<Value> = insts
        .iter()
        .map(|i| json!({"instType": "USDT-FUTURES", "channel": "ticker", "instId": i}))
        .collect();
    ws.send(json!({"op": "subscribe", "args": args}).to_string())
        .await?;
    loop {
        match timeout(Duration::from_secs(25), ws.recv()).await {
            Err(_) => ws.send("ping".into()).await?,
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    if t == "pong" {
                        continue;
                    }
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    if text(&v, "event") == "error" {
                        return Err(StreamError::Refused(format!(
                            "Bitget mark stream: {} {}",
                            text(&v, "code"),
                            text(&v, "msg")
                        )));
                    }
                    send_ticks(tx, parse_bitget_mark(&v)).await?;
                }
                WsFrame::Ping(p) => ws.pong(p).await?,
                WsFrame::Close => return Ok(()),
                _ => {}
            },
        }
    }
}

pub async fn gate_mark_stream(
    client: &Client,
    insts: &[String],
    tx: &mpsc::Sender<MarkTick>,
) -> Result<(), StreamError> {
    if insts.is_empty() {
        return Ok(());
    }
    let mut ws = timeout(Duration::from_secs(15), client.transport.ws(GATE_PUBLIC_WS))
        .await
        .map_err(|e| StreamError::Connect(e.to_string()))??;
    let ts = chrono::Utc::now().timestamp();
    let sub = json!({
        "time": ts,
        "channel": "futures.tickers",
        "event": "subscribe",
        "payload": insts
    });
    ws.send(sub.to_string()).await?;
    loop {
        match timeout(Duration::from_secs(25), ws.recv()).await {
            Err(_) => {
                let ts = chrono::Utc::now().timestamp();
                ws.send(json!({"time": ts, "channel": "futures.ping"}).to_string())
                    .await?;
            }
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    send_ticks(tx, parse_gate_mark(&v)).await?;
                }
                WsFrame::Ping(p) => ws.pong(p).await?,
                WsFrame::Close => return Ok(()),
                _ => {}
            },
        }
    }
}

pub async fn deribit_mark_stream(
    client: &Client,
    insts: &[String],
    tx: &mpsc::Sender<MarkTick>,
) -> Result<(), StreamError> {
    let futures_only: Vec<&String> = insts.iter().filter(|i| !is_option_inst(i)).collect();
    if futures_only.is_empty() {
        return Ok(());
    }
    let mut ws = timeout(
        Duration::from_secs(15),
        client.transport.ws(DERIBIT_PUBLIC_WS),
    )
    .await
    .map_err(|e| StreamError::Connect(e.to_string()))??;
    let channels: Vec<String> = futures_only
        .iter()
        .map(|i| format!("ticker.{i}.100ms"))
        .collect();
    let sub = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "public/subscribe",
        "params": {"channels": channels}
    });
    ws.send(sub.to_string()).await?;
    loop {
        match timeout(Duration::from_secs(30), ws.recv()).await {
            Err(_) => {
                ws.send(json!({"jsonrpc": "2.0", "id": 0, "method": "public/test"}).to_string())
                    .await?;
            }
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    send_ticks(tx, parse_deribit_mark(&v)).await?;
                }
                WsFrame::Ping(p) => ws.pong(p).await?,
                WsFrame::Close => return Ok(()),
                _ => {}
            },
        }
    }
}

pub async fn kraken_mark_stream(
    client: &Client,
    insts: &[String],
    tx: &mpsc::Sender<MarkTick>,
) -> Result<(), StreamError> {
    if insts.is_empty() {
        return Ok(());
    }
    let mut ws = timeout(
        Duration::from_secs(15),
        client.transport.ws(KRAKEN_PUBLIC_WS),
    )
    .await
    .map_err(|e| StreamError::Connect(e.to_string()))??;
    let sub = json!({
        "event": "subscribe",
        "feed": "ticker",
        "product_ids": insts
    });
    ws.send(sub.to_string()).await?;
    loop {
        match timeout(Duration::from_secs(30), ws.recv()).await {
            Err(_) => ws.ping(Vec::new()).await?,
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    send_ticks(tx, parse_kraken_mark(&v)).await?;
                }
                WsFrame::Ping(p) => ws.pong(p).await?,
                WsFrame::Close => return Ok(()),
                _ => {}
            },
        }
    }
}

pub async fn coinbase_mark_stream(
    client: &Client,
    insts: &[String],
    tx: &mpsc::Sender<MarkTick>,
) -> Result<(), StreamError> {
    if insts.is_empty() {
        return Ok(());
    }
    let mut ws = timeout(
        Duration::from_secs(15),
        client.transport.ws(COINBASE_PUBLIC_WS),
    )
    .await
    .map_err(|e| StreamError::Connect(e.to_string()))??;
    let sub = json!({
        "type": "subscribe",
        "product_ids": insts,
        "channel": "ticker"
    });
    ws.send(sub.to_string()).await?;
    loop {
        match timeout(Duration::from_secs(30), ws.recv()).await {
            Err(_) => ws.ping(Vec::new()).await?,
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    if text(&v, "type") == "error" {
                        return Err(StreamError::Refused(format!(
                            "Coinbase mark stream: {}",
                            text(&v, "message")
                        )));
                    }
                    send_ticks(tx, parse_coinbase_mark(&v)).await?;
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
    use crate::{fake, ExchangeError, HttpRequest, HttpResponse, Keys, Transport, WsLink};
    use async_trait::async_trait;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    #[test]
    fn parses_okx_mark() {
        let v = json!({
            "arg": {"channel": "mark-price", "instId": "BTC-USDT-SWAP"},
            "data": [
                {"instId": "BTC-USDT-SWAP", "markPx": "98123.5", "ts": "1700000000000"},
                {"instId": "ETH-USDT-SWAP", "markPx": "0"}
            ]
        });
        assert_eq!(
            parse_okx_mark(&v),
            vec![MarkTick {
                inst: "BTC-USDT-SWAP".into(),
                mark: 98123.5
            }]
        );
        assert!(parse_okx_mark(&json!({"arg": {"channel": "tickers"}, "data": []})).is_empty());
    }

    #[test]
    fn parses_binance_mark() {
        let v = json!({
            "stream": "btcusdt@markPrice@1s",
            "data": {"e": "markPriceUpdate", "s": "BTCUSDT", "p": "97500.25"}
        });
        assert_eq!(
            parse_binance_mark(&v),
            vec![MarkTick {
                inst: "BTCUSDT".into(),
                mark: 97500.25
            }]
        );
        let direct = json!({"e": "markPriceUpdate", "s": "ETHUSDT", "p": "3200.1"});
        assert_eq!(
            parse_binance_mark(&direct),
            vec![MarkTick {
                inst: "ETHUSDT".into(),
                mark: 3200.1
            }]
        );
        assert!(parse_binance_mark(
            &json!({"data": {"e": "aggTrade", "s": "BTCUSDT", "p": "97500"}})
        )
        .is_empty());
        assert!(parse_binance_mark(
            &json!({"data": {"e": "markPriceUpdate", "s": "BTCUSDT", "p": "0"}})
        )
        .is_empty());
    }

    #[test]
    fn parses_bybit_mark_and_ignores_delta_without_mark() {
        let full = json!({
            "topic": "tickers.BTCUSDT",
            "type": "snapshot",
            "data": {"symbol": "BTCUSDT", "markPrice": "98000.5"}
        });
        assert_eq!(
            parse_bybit_mark(&full),
            vec![MarkTick {
                inst: "BTCUSDT".into(),
                mark: 98000.5
            }]
        );
        let delta_no_mark = json!({
            "topic": "tickers.BTCUSDT",
            "type": "delta",
            "data": {"lastPrice": "98010"}
        });
        assert!(parse_bybit_mark(&delta_no_mark).is_empty());
        let delta_with_mark = json!({
            "topic": "tickers.ETHUSDT",
            "type": "delta",
            "data": {"markPrice": "3450.25"}
        });
        assert_eq!(
            parse_bybit_mark(&delta_with_mark),
            vec![MarkTick {
                inst: "ETHUSDT".into(),
                mark: 3450.25
            }]
        );
    }

    #[test]
    fn parses_hyperliquid_mark() {
        let v = json!({
            "channel": "activeAssetCtx",
            "data": {"coin": "SOL", "ctx": {"markPx": "182.45"}}
        });
        assert_eq!(
            parse_hl_mark(&v),
            vec![MarkTick {
                inst: "SOL".into(),
                mark: 182.45
            }]
        );
        assert!(parse_hl_mark(
            &json!({"channel": "activeAssetCtx", "data": {"coin": "SOL", "ctx": {"markPx": "-1"}}})
        )
        .is_empty());
        assert!(parse_hl_mark(&json!({"channel": "pong"})).is_empty());
    }

    #[test]
    fn parses_bitget_mark_with_last_fallback() {
        let v = json!({
            "arg": {"instType": "USDT-FUTURES", "channel": "ticker", "instId": "BTCUSDT"},
            "data": [{"instId": "BTCUSDT", "markPrice": "97000.1", "lastPr": "97005.0"}]
        });
        assert_eq!(
            parse_bitget_mark(&v),
            vec![MarkTick {
                inst: "BTCUSDT".into(),
                mark: 97000.1
            }]
        );
        let fallback = json!({
            "arg": {"instType": "USDT-FUTURES", "channel": "ticker", "instId": "ETHUSDT"},
            "data": [{"instId": "ETHUSDT", "markPrice": "", "lastPr": "3300.5"}]
        });
        assert_eq!(
            parse_bitget_mark(&fallback),
            vec![MarkTick {
                inst: "ETHUSDT".into(),
                mark: 3300.5
            }]
        );
        let empty = json!({
            "arg": {"channel": "ticker"},
            "data": [{"instId": "ETHUSDT", "markPrice": "0", "lastPr": "0"}]
        });
        assert!(parse_bitget_mark(&empty).is_empty());
    }

    #[test]
    fn parses_gate_mark() {
        let v = json!({
            "channel": "futures.tickers",
            "event": "update",
            "result": [{"contract": "BTC_USDT", "mark_price": "98200.5"}]
        });
        assert_eq!(
            parse_gate_mark(&v),
            vec![MarkTick {
                inst: "BTC_USDT".into(),
                mark: 98200.5
            }]
        );
        assert!(parse_gate_mark(&json!({"channel": "futures.tickers", "event": "subscribe", "result": {"status": "success"}})).is_empty());
    }

    #[test]
    fn parses_deribit_mark_and_skips_options() {
        let perp = json!({
            "jsonrpc": "2.0",
            "method": "subscription",
            "params": {
                "channel": "ticker.BTC-PERPETUAL.100ms",
                "data": {"instrument_name": "BTC-PERPETUAL", "mark_price": 98300.25}
            }
        });
        assert_eq!(
            parse_deribit_mark(&perp),
            vec![MarkTick {
                inst: "BTC-PERPETUAL".into(),
                mark: 98300.25
            }]
        );
        let opt = json!({
            "params": {"data": {"instrument_name": "BTC-26DEC26-100000-C", "mark_price": 0.05}}
        });
        assert!(parse_deribit_mark(&opt).is_empty());
    }

    #[test]
    fn parses_kraken_mark() {
        let v = json!({
            "feed": "ticker",
            "product_id": "PF_XBTUSD",
            "markPrice": 98111.5
        });
        assert_eq!(
            parse_kraken_mark(&v),
            vec![MarkTick {
                inst: "PF_XBTUSD".into(),
                mark: 98111.5
            }]
        );
        assert!(parse_kraken_mark(
            &json!({"feed": "ticker", "product_id": "PF_XBTUSD", "markPrice": 0})
        )
        .is_empty());
    }

    #[test]
    fn parses_coinbase_mark() {
        let v = json!({
            "channel": "ticker",
            "events": [{
                "type": "update",
                "tickers": [
                    {"product_id": "BTC-USD", "price": "98120.5"},
                    {"product_id": "ETH-USD", "price": "0"}
                ]
            }]
        });
        assert_eq!(
            parse_coinbase_mark(&v),
            vec![MarkTick {
                inst: "BTC-USD".into(),
                mark: 98120.5
            }]
        );
        assert!(parse_coinbase_mark(&json!({"channel": "heartbeats"})).is_empty());
    }

    #[tokio::test]
    async fn okx_mark_stream_subscribes_and_emits() {
        let (c, t) = fake::client();
        t.ws_script(|_| {
            vec![
                "pong".into(),
                json!({
                    "arg": {"channel": "mark-price", "instId": "BTC-USDT-SWAP"},
                    "data": [{"instId": "BTC-USDT-SWAP", "markPx": "99000.5"}]
                })
                .to_string(),
            ]
        });
        let (tx, mut rx) = mpsc::channel(8);
        okx_mark_stream(&c, &["BTC-USDT-SWAP".into()], &tx)
            .await
            .unwrap();
        assert_eq!(*t.ws_urls.lock().unwrap(), vec![OKX_PUBLIC_WS]);
        let sent = t.ws_sent.lock().unwrap();
        let sub: Value = serde_json::from_str(&sent[0]).unwrap();
        assert_eq!(sub["op"], "subscribe");
        assert_eq!(sub["args"][0]["channel"], "mark-price");
        assert_eq!(sub["args"][0]["instId"], "BTC-USDT-SWAP");
        assert_eq!(
            rx.try_recv().unwrap(),
            MarkTick {
                inst: "BTC-USDT-SWAP".into(),
                mark: 99000.5
            }
        );
    }

    #[tokio::test]
    async fn hl_mark_stream_subscribes_each_coin_and_emits() {
        let (c, t) = fake::client();
        t.ws_script(|msg| {
            let v: Value = serde_json::from_str(msg).unwrap();
            let coin = v["subscription"]["coin"].as_str().unwrap_or("");
            vec![json!({
                "channel": "activeAssetCtx",
                "data": {"coin": coin, "ctx": {"markPx": if coin == "BTC" { "98500" } else { "3200" }}}
            })
            .to_string()]
        });
        let (tx, mut rx) = mpsc::channel(8);
        hl_mark_stream(&c, &["BTC".into(), "ETH".into()], &tx)
            .await
            .unwrap();
        assert_eq!(*t.ws_urls.lock().unwrap(), vec![HL_PUBLIC_WS]);
        assert_eq!(t.ws_sent.lock().unwrap().len(), 2);
        assert_eq!(
            rx.try_recv().unwrap(),
            MarkTick {
                inst: "BTC".into(),
                mark: 98500.0
            }
        );
        assert_eq!(
            rx.try_recv().unwrap(),
            MarkTick {
                inst: "ETH".into(),
                mark: 3200.0
            }
        );
    }

    struct PushTransport {
        urls: Mutex<Vec<String>>,
        frames: Vec<String>,
    }

    struct PushWs(VecDeque<String>);

    #[async_trait]
    impl WsLink for PushWs {
        async fn send(&mut self, _text: String) -> Result<(), ExchangeError> {
            Ok(())
        }
        async fn send_login(&mut self, _t: String, _k: &dyn Keys) -> Result<(), ExchangeError> {
            Ok(())
        }
        async fn pong(&mut self, _p: Vec<u8>) -> Result<(), ExchangeError> {
            Ok(())
        }
        async fn ping(&mut self, _p: Vec<u8>) -> Result<(), ExchangeError> {
            Ok(())
        }
        async fn recv(&mut self) -> Option<Result<WsFrame, ExchangeError>> {
            self.0.pop_front().map(|s| Ok(WsFrame::Text(s)))
        }
    }

    #[async_trait]
    impl Transport for PushTransport {
        async fn send(
            &self,
            _req: HttpRequest,
            _keys: Option<&dyn Keys>,
        ) -> Result<HttpResponse, ExchangeError> {
            Err(ExchangeError::Network("unused".into()))
        }
        async fn ws(&self, url: &str) -> Result<Box<dyn WsLink>, ExchangeError> {
            self.urls.lock().unwrap().push(url.to_string());
            Ok(Box::new(PushWs(self.frames.clone().into())))
        }
    }

    #[tokio::test]
    async fn binance_mark_stream_connects_combined_url_and_emits() {
        let t = Arc::new(PushTransport {
            urls: Mutex::new(Vec::new()),
            frames: vec![json!({
                "stream": "btcusdt@markPrice@1s",
                "data": {"e": "markPriceUpdate", "s": "BTCUSDT", "p": "97888.8"}
            })
            .to_string()],
        });
        let c = Client::with_transport(t.clone());
        let (tx, mut rx) = mpsc::channel(8);
        binance_mark_stream(&c, &["BTCUSDT".into(), "ETHUSDT".into()], &tx)
            .await
            .unwrap();
        assert_eq!(
            *t.urls.lock().unwrap(),
            vec!["wss://fstream.binance.com/stream?streams=btcusdt@markPrice@1s/ethusdt@markPrice@1s"]
        );
        assert_eq!(
            rx.try_recv().unwrap(),
            MarkTick {
                inst: "BTCUSDT".into(),
                mark: 97888.8
            }
        );
    }
}
