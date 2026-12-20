//! Hyperliquid: everything is public and read by wallet address, so an account needs no key and can never trade.

use crate::history::{int, num, text};
use crate::live::{AccountView, CloseResult};
use crate::stream::{Event, OrderEvent, StreamError};
use crate::{Client, ExchangeError, HttpRequest, KeyCheck, KeyProblem, ProblemCode, WsFrame};
use sealpilot_core::live::{Order, Position, Stop};
use sealpilot_core::trips::base_of;
use sealpilot_core::{Dir, Fill, Income, IncomeKind, PosSide, Side};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::timeout;

pub const HL_WS: &str = "wss://api.hyperliquid.xyz/ws";
/// `userFillsByTime` answers at most this many fills per call.
const FILLS_PAGE: usize = 2000;

/// A wallet address in the form Hyperliquid expects (lower-case 0x + 40 hex digits).
pub fn normalize_address(s: &str) -> Option<String> {
    let s = s.trim();
    let hex = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    (hex.len() == 40 && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| format!("0x{}", hex.to_ascii_lowercase()))
}

/// Perpetual fills only: spot coins are "@107" or "PURR/USDC", spot fills say "Buy"/"Sell".
fn is_perp(f: &Value) -> bool {
    let coin = text(f, "coin");
    let dir = text(f, "dir");
    !(coin.starts_with('@') || coin.contains('/') || dir == "Buy" || dir == "Sell")
}

fn is_liquidation(f: &Value) -> bool {
    f.get("liquidation").is_some_and(|l| !l.is_null()) || text(f, "dir").contains("Liquidat")
}

pub fn hl_fill(f: &Value) -> Fill {
    Fill {
        inst: text(f, "coin"),
        ts: int(f, "time"),
        side: if text(f, "side") == "B" {
            Side::Buy
        } else {
            Side::Sell
        },
        pos_side: PosSide::Both,
        px: num(f, "px"),
        qty: num(f, "sz"),
        // Hyperliquid reports the fee as a positive cost (builder fee included).
        fee: -num(f, "fee"),
        realized: num(f, "closedPnl"),
        maker: f.get("crossed").and_then(Value::as_bool) == Some(false),
        trade_id: text(f, "tid"),
        order_id: text(f, "oid"),
    }
}

/// Funding payments, plus a zero-amount liquidation mark for each liquidation fill so the trade is flagged.
pub fn hl_income(funding: &[Value], fills: &[Value]) -> Vec<(Income, String)> {
    let mut out: Vec<(Income, String)> = funding
        .iter()
        .filter_map(|r| {
            let d = r.get("delta")?;
            (text(d, "type") == "funding").then(|| {
                (
                    Income {
                        ts: int(r, "time"),
                        kind: IncomeKind::Funding,
                        inst: text(d, "coin"),
                        amount: num(d, "usdc"),
                    },
                    format!(
                        "f:{}:{}:{}",
                        text(r, "hash"),
                        text(d, "coin"),
                        int(r, "time")
                    ),
                )
            })
        })
        .collect();
    for f in fills.iter().filter(|f| is_perp(f) && is_liquidation(f)) {
        out.push((
            Income {
                ts: int(f, "time"),
                kind: IncomeKind::LiquidationFee,
                inst: text(f, "coin"),
                amount: 0.0,
            },
            format!("liq:{}", text(f, "tid")),
        ));
    }
    out
}

impl Client {
    async fn hl_info(&self, body: Value) -> Result<Value, ExchangeError> {
        let r = self
            .transport
            .send(
                HttpRequest::new("POST", format!("{}/info", self.hyperliquid_base)).json(&body),
                None,
            )
            .await?;
        let status = r.status;
        if status == 451 {
            return Err(ExchangeError::Restricted);
        }
        let t = r.text();
        if !r.is_success() {
            return Err(ExchangeError::Refused(format!(
                "Hyperliquid HTTP {status}: {}",
                t.chars().take(200).collect::<String>()
            )));
        }
        serde_json::from_str(&t).map_err(|e| ExchangeError::Network(e.to_string()))
    }

    /// An address is accepted when Hyperliquid knows it as a trading account (not an API wallet).
    pub async fn hl_check(&self, address: &str) -> Result<KeyCheck, ExchangeError> {
        let mut check = KeyCheck {
            read_only: true,
            problems: Vec::new(),
            account_kind: "hyperliquid".into(),
            ip_restricted: None,
        };
        let Some(addr) = normalize_address(address) else {
            check.read_only = false;
            check
                .problems
                .push(KeyProblem::new("hyperliquid", ProblemCode::BadAddress));
            return Ok(check);
        };
        let role = self
            .hl_info(json!({"type": "userRole", "user": addr}))
            .await?;
        match text(&role, "role").as_str() {
            "missing" => {
                check.read_only = false;
                check
                    .problems
                    .push(KeyProblem::new("hyperliquid", ProblemCode::NoAccount));
            }
            "agent" => {
                check.read_only = false;
                check
                    .problems
                    .push(KeyProblem::new("hyperliquid", ProblemCode::ApiWallet));
            }
            _ => {
                // Any well-formed address is a "user"; one with no balance and no fills is almost surely a typo.
                let st = self
                    .hl_info(json!({"type": "clearinghouseState", "user": addr}))
                    .await?;
                let value = st
                    .get("marginSummary")
                    .map(|m| num(m, "accountValue"))
                    .unwrap_or(0.0);
                if value == 0.0 {
                    let fills = self
                        .hl_info(json!({"type": "userFills", "user": addr}))
                        .await?;
                    if fills.as_array().is_none_or(Vec::is_empty) {
                        check.read_only = false;
                        check
                            .problems
                            .push(KeyProblem::new("hyperliquid", ProblemCode::EmptyAccount));
                    }
                }
            }
        }
        Ok(check)
    }

    /// Perpetual fills from `start_ms` on, oldest first. Hyperliquid keeps only the 10,000 most recent fills.
    pub async fn hl_fills(&self, user: &str, start_ms: i64) -> Result<Vec<Value>, ExchangeError> {
        let mut out: Vec<Value> = Vec::new();
        let mut start = start_ms;
        for _ in 0..20 {
            let page = self.hl_info(json!({"type": "userFillsByTime", "user": user, "startTime": start, "aggregateByTime": false})).await?;
            let rows = page.as_array().cloned().unwrap_or_default();
            if rows.is_empty() {
                break;
            }
            let last = rows.iter().map(|f| int(f, "time")).max().unwrap_or(start);
            let full = rows.len() >= FILLS_PAGE;
            out.extend(rows);
            if !full || last < start {
                break;
            }
            // Fills sharing the last millisecond are asked for again; duplicates are dropped by trade id.
            start = last;
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        let mut seen = std::collections::HashSet::new();
        out.retain(|f| is_perp(f) && seen.insert(text(f, "tid")));
        out.sort_by_key(|f| int(f, "time"));
        Ok(out)
    }

    pub async fn hl_funding(&self, user: &str, start_ms: i64) -> Result<Vec<Value>, ExchangeError> {
        let mut out: Vec<Value> = Vec::new();
        let mut start = start_ms;
        for _ in 0..50 {
            let page = self
                .hl_info(json!({"type": "userFunding", "user": user, "startTime": start}))
                .await?;
            let rows = page.as_array().cloned().unwrap_or_default();
            let Some(last) = rows.iter().map(|r| int(r, "time")).max() else {
                break;
            };
            let n = rows.len();
            out.extend(rows);
            if n < 500 || last < start {
                break;
            }
            start = last + 1;
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        Ok(out)
    }

    /// Names of the builder-deployed perp dexes; "" is the main one.
    async fn hl_dexes(&self) -> Vec<String> {
        let mut out = vec![String::new()];
        if let Ok(Value::Array(a)) = self.hl_info(json!({"type": "perpDexs"})).await {
            out.extend(
                a.iter()
                    .filter_map(|d| d.get("name").and_then(Value::as_str))
                    .map(str::to_string),
            );
        }
        out
    }

    pub async fn hl_view(&self, user: &str, account: i64) -> Result<AccountView, ExchangeError> {
        let mut view = AccountView::default();
        let mut dexes_with_positions = vec![String::new()];
        for dex in self.hl_dexes().await {
            let st = match self
                .hl_info(json!({"type": "clearinghouseState", "user": user, "dex": dex}))
                .await
            {
                Ok(v) => v,
                // A failing side dex should not hide the main account.
                Err(_) if !dex.is_empty() => continue,
                Err(e) => return Err(e),
            };
            let ps = hl_positions(&st, account);
            if !ps.is_empty() && !dex.is_empty() {
                dexes_with_positions.push(dex);
            }
            view.positions.extend(ps);
        }
        for dex in dexes_with_positions {
            let orders = self
                .hl_info(json!({"type": "frontendOpenOrders", "user": user, "dex": dex}))
                .await?;
            let (stops, open) = hl_orders(
                orders.as_array().map(Vec::as_slice).unwrap_or(&[]),
                &view.positions,
                account,
            );
            view.stops.extend(stops);
            view.orders.extend(open);
        }
        Ok(view)
    }

    /// Trade results, fees and funding since `start_ms`.
    pub async fn hl_realized_since(&self, user: &str, start_ms: i64) -> Result<f64, ExchangeError> {
        let fills = self.hl_fills(user, start_ms).await?;
        let funding = self.hl_funding(user, start_ms).await?;
        let trades: f64 = fills
            .iter()
            .map(|f| num(f, "closedPnl") - num(f, "fee"))
            .sum();
        let fund: f64 = funding
            .iter()
            .filter_map(|r| r.get("delta"))
            .map(|d| num(d, "usdc"))
            .sum();
        Ok(trades + fund)
    }

    pub async fn hl_close_result(
        &self,
        user: &str,
        coin: &str,
        opened_ms: i64,
    ) -> Result<Option<CloseResult>, ExchangeError> {
        let fills: Vec<Value> = self
            .hl_fills(user, opened_ms - 60_000)
            .await?
            .into_iter()
            .filter(|f| text(f, "coin") == coin)
            .collect();
        Ok(hl_close_of(&fills))
    }
}

/// The result of a position from its fills: None until a closing fill is seen.
pub fn hl_close_of(fills: &[Value]) -> Option<CloseResult> {
    let closing = fills.iter().any(|f| {
        let d = text(f, "dir");
        d.starts_with("Close") || d.contains('>') || is_liquidation(f)
    });
    closing.then(|| CloseResult {
        pnl: fills
            .iter()
            .map(|f| num(f, "closedPnl") - num(f, "fee"))
            .sum(),
        liquidated: fills.iter().any(is_liquidation),
    })
}

pub fn hl_positions(state: &Value, account: i64) -> Vec<Position> {
    let empty = Vec::new();
    state
        .get("assetPositions")
        .and_then(Value::as_array)
        .unwrap_or(&empty)
        .iter()
        .filter_map(|ap| {
            let p = ap.get("position")?;
            let szi = num(p, "szi");
            if szi == 0.0 {
                return None;
            }
            let qty = szi.abs();
            let value = num(p, "positionValue");
            let coin = text(p, "coin");
            let lev = p
                .get("leverage")
                .map(|l| num(l, "value"))
                .filter(|x| *x > 0.0);
            let liq = num(p, "liquidationPx");
            Some(Position {
                account,
                base: base_of(&coin),
                inst: coin,
                dir: if szi > 0.0 { Dir::Long } else { Dir::Short },
                qty,
                entry: num(p, "entryPx"),
                mark: value / qty,
                upl: num(p, "unrealizedPnl"),
                notional: value,
                opened_ms: None,
                leverage: lev,
                liq_px: (liq > 0.0).then_some(liq),
            })
        })
        .collect()
}

/// Split open orders into stops that protect a position and plain resting orders.
pub fn hl_orders(
    orders: &[Value],
    positions: &[Position],
    account: i64,
) -> (Vec<Stop>, Vec<Order>) {
    let mut stops = Vec::new();
    let mut open = Vec::new();
    for o in orders {
        let coin = text(o, "coin");
        let sell = text(o, "side") == "A";
        let trigger = o.get("isTrigger").and_then(Value::as_bool).unwrap_or(false);
        let reduce = o
            .get("reduceOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let pos_tpsl = o
            .get("isPositionTpsl")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if trigger {
            let Some(p) = positions.iter().find(|p| p.inst == coin) else {
                continue;
            };
            // The stop must close this position: a sell for a long, a buy for a short.
            let closes = (p.dir == Dir::Long) == sell;
            let tp = num(o, "triggerPx");
            let losing = match p.dir {
                Dir::Long => tp > 0.0 && tp < p.mark,
                Dir::Short => tp > p.mark,
            };
            if closes && (reduce || pos_tpsl) && losing {
                let sz = num(o, "sz");
                let frac = if pos_tpsl || sz <= 0.0 {
                    1.0
                } else {
                    (sz / p.qty).min(1.0)
                };
                stops.push(Stop {
                    account,
                    inst: coin,
                    dir: p.dir,
                    trigger: tp,
                    frac,
                });
            }
            continue;
        }
        open.push(Order {
            account,
            inst: coin,
            side: if sell { "sell" } else { "buy" }.into(),
            dir: None,
            px: num(o, "limitPx"),
            qty: num(o, "sz"),
            kind: text(o, "orderType").to_ascii_lowercase(),
            reduce_only: reduce,
            id: text(o, "oid"),
        });
    }
    (stops, open)
}

/// Events from one WebSocket message (`orderUpdates` and `user` channels).
pub fn hl_events(m: &Value) -> Vec<Event> {
    let data = m.get("data").cloned().unwrap_or(Value::Null);
    match text(m, "channel").as_str() {
        "orderUpdates" => data
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|u| {
                        let o = u.get("order").cloned().unwrap_or(Value::Null);
                        let status = match text(u, "status").as_str() {
                            "open" => "new",
                            "filled" => "filled",
                            "triggered" => "other",
                            s if s.to_ascii_lowercase().contains("cancel") || s == "rejected" => {
                                "canceled"
                            }
                            _ => "other",
                        };
                        let orig = num(&o, "origSz");
                        Event::Order(OrderEvent {
                            ts: int(u, "statusTimestamp"),
                            inst: text(&o, "coin"),
                            side: if text(&o, "side") == "A" {
                                "sell"
                            } else {
                                "buy"
                            }
                            .into(),
                            status: status.into(),
                            kind: "limit".into(),
                            px: num(&o, "limitPx"),
                            qty: orig,
                            filled: (orig - num(&o, "sz")).max(0.0),
                            avg: num(&o, "limitPx"),
                            reduce_only: o
                                .get("reduceOnly")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            pnl: 0.0,
                            liquidation: false,
                            id: text(&o, "oid"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
        "user" => {
            let mut out = Vec::new();
            if let Some(fills) = data.get("fills").and_then(Value::as_array) {
                for f in fills.iter().filter(|f| is_perp(f) && is_liquidation(f)) {
                    out.push(Event::Order(OrderEvent {
                        ts: int(f, "time"),
                        inst: text(f, "coin"),
                        side: if text(f, "side") == "A" {
                            "sell"
                        } else {
                            "buy"
                        }
                        .into(),
                        status: "filled".into(),
                        kind: "liquidation".into(),
                        px: num(f, "px"),
                        qty: num(f, "sz"),
                        filled: num(f, "sz"),
                        avg: num(f, "px"),
                        reduce_only: true,
                        pnl: num(f, "closedPnl"),
                        liquidation: true,
                        id: text(f, "tid"),
                    }));
                }
            }
            out.push(Event::AccountChanged);
            out
        }
        _ => Vec::new(),
    }
}

/// One Hyperliquid connection for an address. Returns when it drops.
pub async fn hl_stream(
    client: &Client,
    url: &str,
    user: &str,
    tx: &mpsc::Sender<Event>,
) -> Result<(), StreamError> {
    let mut ws = timeout(Duration::from_secs(15), client.transport.ws(url))
        .await
        .map_err(|e| StreamError::Connect(e.to_string()))??;
    for sub in [
        json!({"type": "orderUpdates", "user": user}),
        json!({"type": "userEvents", "user": user}),
    ] {
        ws.send(json!({"method": "subscribe", "subscription": sub}).to_string())
            .await?;
    }
    loop {
        match timeout(Duration::from_secs(30), ws.recv()).await {
            // Hyperliquid drops connections that stay quiet for a minute.
            Err(_) => ws.send(r#"{"method":"ping"}"#.into()).await?,
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(t.as_str()) else {
                        continue;
                    };
                    if text(&v, "channel") == "error" {
                        return Err(StreamError::Refused(format!(
                            "Hyperliquid stream: {}",
                            text(&v, "data")
                        )));
                    }
                    for e in hl_events(&v) {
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

    #[tokio::test]
    async fn address_check_codes() {
        let (c, t) = crate::fake::client();
        let bad = c.hl_check("0x12").await.unwrap();
        assert!(!bad.read_only);
        assert_eq!(bad.codes(), [ProblemCode::BadAddress]);
        assert!(t.paths().is_empty(), "nothing asked for a bad address");
        let addr = "0xabcdef0123456789abcdef0123456789abcdef01";
        for (answer, code) in [
            (r#"{"role":"missing"}"#, ProblemCode::NoAccount),
            (r#"{"role":"agent"}"#, ProblemCode::ApiWallet),
            // A user with no balance (and, the same answer, no fills).
            (
                r#"{"role":"user","marginSummary":{"accountValue":"0"}}"#,
                ProblemCode::EmptyAccount,
            ),
        ] {
            t.route("/info", answer);
            let r = c.hl_check(addr).await.unwrap();
            assert!(!r.read_only);
            assert_eq!(r.codes(), [code]);
            assert_eq!(r.problems[0].venue, "hyperliquid");
        }
        let wallet = KeyProblem::new("hyperliquid", ProblemCode::ApiWallet);
        assert!(wallet
            .text()
            .contains("enter the address of the account it trades for"));
        assert!(wallet.text_in("zh").contains("请填写它代为交易的账户地址"));
        t.route(
            "/info",
            r#"{"role":"user","marginSummary":{"accountValue":"12.5"}}"#,
        );
        assert!(c.hl_check(addr).await.unwrap().read_only);
    }

    #[test]
    fn address_forms() {
        assert_eq!(
            normalize_address(" 0xABCDEF0123456789abcdef0123456789ABCDEF01 ").as_deref(),
            Some("0xabcdef0123456789abcdef0123456789abcdef01")
        );
        assert!(normalize_address("0x123").is_none());
        assert!(normalize_address("abcdef0123456789abcdef0123456789abcdef01").is_none());
    }

    #[test]
    fn fills_become_trades_with_funding_and_liquidation() {
        let fills = [
            json!({"coin": "ETH", "px": "2000", "sz": "1", "side": "B", "time": 1000, "dir": "Open Long", "closedPnl": "0", "fee": "0.9", "crossed": true, "tid": 1, "oid": 11}),
            json!({"coin": "ETH", "px": "1900", "sz": "1", "side": "A", "time": 5000, "dir": "Close Long", "closedPnl": "-100", "fee": "0.85", "crossed": true, "tid": 2, "oid": 12,
                   "liquidation": {"markPx": "1900", "method": "market"}}),
            json!({"coin": "@107", "px": "1", "sz": "5", "side": "B", "time": 6000, "dir": "Buy", "closedPnl": "0", "fee": "0", "tid": 3, "oid": 13}),
        ];
        let perp: Vec<Value> = fills.iter().filter(|f| is_perp(f)).cloned().collect();
        assert_eq!(perp.len(), 2, "spot fills are left out");
        let funding = vec![
            json!({"time": 3000, "hash": "0xh", "delta": {"type": "funding", "coin": "ETH", "usdc": "-1.5", "szi": "1", "fundingRate": "0.0001"}}),
        ];
        let income: Vec<Income> = hl_income(&funding, &perp)
            .into_iter()
            .map(|(i, _)| i)
            .collect();
        let trips =
            sealpilot_core::build_trips(&perp.iter().map(hl_fill).collect::<Vec<_>>(), &income);
        assert_eq!(trips.len(), 1);
        let t = &trips[0];
        assert_eq!((t.dir, t.gross, t.funding), (Dir::Long, -100.0, -1.5));
        assert!((t.fee + 1.75).abs() < 1e-9, "fees are costs: {}", t.fee);
        assert!(t.liquidated);
        let r = hl_close_of(&perp).unwrap();
        assert!((r.pnl + 101.75).abs() < 1e-9 && r.liquidated);
        assert!(hl_close_of(&perp[..1]).is_none(), "not closed yet");
    }

    #[test]
    fn positions_and_stops() {
        let st = json!({"assetPositions": [
            {"type": "oneWay", "position": {"coin": "BTC", "szi": "-0.5", "entryPx": "60000", "positionValue": "31000", "unrealizedPnl": "-1000",
              "liquidationPx": "70000", "leverage": {"type": "cross", "value": 10}}},
            {"type": "oneWay", "position": {"coin": "SOL", "szi": "10", "entryPx": "100", "positionValue": "1050", "unrealizedPnl": "50",
              "liquidationPx": null, "leverage": {"type": "isolated", "value": 3}}}]});
        let ps = hl_positions(&st, 7);
        assert_eq!(ps.len(), 2);
        assert_eq!(
            (ps[0].dir, ps[0].qty, ps[0].mark, ps[0].liq_px),
            (Dir::Short, 0.5, 62000.0, Some(70000.0))
        );
        assert_eq!(ps[1].liq_px, None);
        let orders = vec![
            // Whole-position stop above a short: counts.
            json!({"coin": "BTC", "side": "B", "limitPx": "65000", "sz": "0", "oid": 1, "isTrigger": true, "triggerPx": "65000", "isPositionTpsl": true, "reduceOnly": true, "orderType": "Stop Market"}),
            // Take profit below a short: not a stop.
            json!({"coin": "BTC", "side": "B", "limitPx": "55000", "sz": "0", "oid": 2, "isTrigger": true, "triggerPx": "55000", "isPositionTpsl": true, "reduceOnly": true, "orderType": "Take Profit Market"}),
            // Half-size stop under a long.
            json!({"coin": "SOL", "side": "A", "limitPx": "90", "sz": "5", "oid": 3, "isTrigger": true, "triggerPx": "95", "isPositionTpsl": false, "reduceOnly": true, "orderType": "Stop Market"}),
            json!({"coin": "ETH", "side": "B", "limitPx": "1500", "sz": "2", "oid": 4, "isTrigger": false, "triggerPx": "0.0", "reduceOnly": false, "orderType": "Limit"}),
        ];
        let (stops, open) = hl_orders(&orders, &ps, 7);
        assert_eq!(stops.len(), 2);
        assert_eq!((stops[0].inst.as_str(), stops[0].frac), ("BTC", 1.0));
        assert_eq!((stops[1].inst.as_str(), stops[1].frac), ("SOL", 0.5));
        assert_eq!(open.len(), 1);
        assert_eq!(
            (open[0].side.as_str(), open[0].kind.as_str()),
            ("buy", "limit")
        );
    }

    #[test]
    fn stream_messages() {
        let m = json!({"channel": "orderUpdates", "data": [{"order": {"coin": "ETH", "side": "B", "limitPx": "2000", "sz": "0", "oid": 9, "timestamp": 1, "origSz": "1"},
            "status": "filled", "statusTimestamp": 1700000000000i64}]});
        let e = hl_events(&m);
        let Event::Order(o) = &e[0] else { panic!() };
        assert_eq!(
            (o.status.as_str(), o.filled, o.id.as_str()),
            ("filled", 1.0, "9")
        );
        let m = json!({"channel": "user", "data": {"fills": [{"coin": "ETH", "px": "1900", "sz": "1", "side": "A", "time": 5, "dir": "Close Long",
            "closedPnl": "-100", "fee": "1", "tid": 2, "oid": 12, "liquidation": {"markPx": "1900", "method": "market"}}]}});
        let e = hl_events(&m);
        assert!(matches!(&e[0], Event::Order(o) if o.liquidation));
        assert_eq!(e.last(), Some(&Event::AccountChanged));
    }
}
