//! Bybit V5, unified trading accounts, USDT and USDC perpetuals ("linear"). GET requests only.

use crate::history::{int, num, text};
use crate::live::{AccountView, CloseResult};
use crate::stream::{frame_text, Event, OrderEvent, PositionEvent, StreamError};
use crate::{
    encode_query, Client, ExchangeError, HttpRequest, KeyCheck, KeyProblem, Keys, ProblemCode,
    WsFrame,
};
use hmac::{Hmac, KeyInit, Mac};
use sealpilot_core::live::{Order, Position, Stop};
use sealpilot_core::trips::base_of;
use sealpilot_core::{Dir, Fill, Income, IncomeKind, PosSide, Side};
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::HashSet;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::timeout;

pub const BYBIT_PRIVATE: &str = "wss://stream.bybit.com/v5/private";
const WEEK: i64 = 7 * 86_400_000;
const RECV_WINDOW: &str = "10000";

pub fn bybit_sign(secret: &str, payload: &str) -> String {
    let mut m = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("hmac key");
    m.update(payload.as_bytes());
    hex::encode(m.finalize().into_bytes())
}

pub fn bybit_key_check(r: &Value) -> KeyCheck {
    let mut problems = Vec::new();
    if int(r, "readOnly") != 1 {
        problems.push(KeyProblem::new("bybit", ProblemCode::NotReadOnly));
    }
    if int(r, "uta") != 1 {
        problems.push(KeyProblem::new("bybit", ProblemCode::UnifiedOnly));
    }
    let ips: Vec<String> = r
        .get("ips")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let bound = !ips.is_empty() && !ips.iter().any(|ip| ip == "*" || ip.is_empty());
    KeyCheck {
        read_only: problems.is_empty(),
        problems,
        account_kind: "bybit".into(),
        ip_restricted: Some(bound),
    }
}

fn side_of(s: &str) -> Side {
    if s.eq_ignore_ascii_case("buy") {
        Side::Buy
    } else {
        Side::Sell
    }
}

/// Transaction-log types that move a position (and so are fills).
fn is_fill_type(t: &str) -> bool {
    matches!(t, "TRADE" | "LIQUIDATION" | "ADL" | "DELIVERY")
}

/// A fill from a transaction-log row; `maker` comes from the execution list (same trade id).
pub fn bybit_fill(r: &Value, makers: &HashSet<String>) -> Option<Fill> {
    if !is_fill_type(&text(r, "type")) || num(r, "qty") <= 0.0 {
        return None;
    }
    let id = text(r, "tradeId");
    Some(Fill {
        inst: text(r, "symbol"),
        ts: int(r, "transactionTime"),
        side: side_of(&text(r, "side")),
        pos_side: PosSide::Both,
        px: num(r, "tradePrice"),
        qty: num(r, "qty"),
        // Bybit: fee is positive for a cost.
        fee: -num(r, "fee"),
        realized: num(r, "cashFlow"),
        maker: makers.contains(&id),
        order_id: text(r, "orderId"),
        trade_id: id,
    })
}

/// Funding (SETTLEMENT rows, positive = received) and a zero-amount mark on liquidation fills.
pub fn bybit_income(r: &Value, liquidations: &HashSet<String>) -> Option<(Income, String)> {
    let t = text(r, "type");
    let ts = int(r, "transactionTime");
    let inst = text(r, "symbol");
    if t == "SETTLEMENT" {
        let f = num(r, "funding");
        return (f != 0.0).then(|| {
            (
                Income {
                    ts,
                    kind: IncomeKind::Funding,
                    inst,
                    amount: f,
                },
                format!("s:{}", text(r, "id")),
            )
        });
    }
    let id = text(r, "tradeId");
    (t == "LIQUIDATION" || t == "ADL" || liquidations.contains(&id)).then(|| {
        (
            Income {
                ts,
                kind: IncomeKind::LiquidationFee,
                inst,
                amount: 0.0,
            },
            format!("liq:{id}"),
        )
    })
}

fn dir_of(p: &Value) -> Dir {
    match int(p, "positionIdx") {
        1 => Dir::Long,
        2 => Dir::Short,
        _ if text(p, "side") == "Buy" => Dir::Long,
        _ => Dir::Short,
    }
}

pub fn bybit_positions(list: &[Value], account: i64) -> Vec<Position> {
    list.iter()
        .filter(|p| num(p, "size") > 0.0)
        .map(|p| {
            let inst = text(p, "symbol");
            let liq = num(p, "liqPrice");
            let lev = num(p, "leverage");
            let opened = int(p, "openTime");
            Position {
                account,
                base: base_of(&inst),
                inst,
                dir: dir_of(p),
                qty: num(p, "size"),
                entry: num(p, "avgPrice"),
                mark: num(p, "markPrice"),
                upl: num(p, "unrealisedPnl"),
                notional: num(p, "positionValue"),
                opened_ms: (opened > 0).then_some(opened),
                leverage: (lev > 0.0).then_some(lev),
                liq_px: (liq > 0.0).then_some(liq),
            }
        })
        .collect()
}

fn losing(dir: Dir, trigger: f64, mark: f64) -> bool {
    trigger > 0.0
        && match dir {
            Dir::Long => trigger < mark,
            Dir::Short => trigger > mark,
        }
}

/// Stops: the position's own stop-loss (whole position), and partial or plain conditional orders that reduce it.
/// Full-mode "StopLoss" orders are the same stop as the position field and are not counted twice.
pub fn bybit_stops(
    raw_positions: &[Value],
    conditional: &[Value],
    positions: &[Position],
    account: i64,
) -> Vec<Stop> {
    let mut out = Vec::new();
    for (raw, p) in raw_positions
        .iter()
        .filter(|p| num(p, "size") > 0.0)
        .zip(positions)
    {
        let sl = num(raw, "stopLoss");
        if losing(p.dir, sl, p.mark) {
            out.push(Stop {
                account,
                inst: p.inst.clone(),
                dir: p.dir,
                trigger: sl,
                frac: 1.0,
            });
        }
    }
    for o in conditional {
        let kind = text(o, "stopOrderType");
        if text(o, "orderStatus") != "Untriggered" || !(kind == "PartialStopLoss" || kind == "Stop")
        {
            continue;
        }
        let reduces = o
            .get("reduceOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || o.get("closeOnTrigger")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            || kind == "PartialStopLoss";
        let sell = text(o, "side") == "Sell";
        let inst = text(o, "symbol");
        let Some(p) = positions
            .iter()
            .find(|p| p.inst == inst && (p.dir == Dir::Long) == sell)
        else {
            continue;
        };
        let tp = num(o, "triggerPrice");
        if reduces && losing(p.dir, tp, p.mark) {
            let q = num(o, "qty");
            let frac = if q <= 0.0 { 1.0 } else { (q / p.qty).min(1.0) };
            out.push(Stop {
                account,
                inst,
                dir: p.dir,
                trigger: tp,
                frac,
            });
        }
    }
    out
}

pub fn bybit_orders(list: &[Value], account: i64) -> Vec<Order> {
    list.iter()
        .filter(|o| text(o, "stopOrderType").is_empty())
        .map(|o| Order {
            account,
            inst: text(o, "symbol"),
            side: text(o, "side").to_ascii_lowercase(),
            dir: match int(o, "positionIdx") {
                1 => Some(Dir::Long),
                2 => Some(Dir::Short),
                _ => None,
            },
            px: num(o, "price"),
            qty: if num(o, "leavesQty") > 0.0 {
                num(o, "leavesQty")
            } else {
                num(o, "qty")
            },
            kind: text(o, "orderType").to_ascii_lowercase(),
            reduce_only: o
                .get("reduceOnly")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            id: text(o, "orderId"),
        })
        .collect()
}

/// The result of a closed position from its closed-PnL records (Bybit's closedPnl includes fees and funding).
pub fn bybit_close_of(rows: &[Value], since_ms: i64) -> Option<CloseResult> {
    let rs: Vec<&Value> = rows
        .iter()
        .filter(|r| int(r, "updatedTime") >= since_ms)
        .collect();
    (!rs.is_empty()).then(|| CloseResult {
        pnl: rs.iter().map(|r| num(r, "closedPnl")).sum(),
        liquidated: rs.iter().any(|r| text(r, "execType") == "BustTrade"),
    })
}

impl Client {
    pub async fn bybit_get(
        &self,
        c: &dyn Keys,
        path: &str,
        q: &[(&str, String)],
    ) -> Result<Value, ExchangeError> {
        let qs = encode_query(q);
        let ts = chrono::Utc::now().timestamp_millis().to_string();
        let sign = hex::encode(
            c.hmac_sha256(format!("{ts}{}{RECV_WINDOW}{qs}", c.key()).as_bytes())
                .await?,
        );
        let url = if qs.is_empty() {
            format!("{}{path}", self.bybit_base)
        } else {
            format!("{}{path}?{qs}", self.bybit_base)
        };
        let req = HttpRequest::get(url)
            .header("X-BAPI-API-KEY", c.key())
            .header("X-BAPI-TIMESTAMP", ts)
            .header("X-BAPI-SIGN", sign)
            .header("X-BAPI-RECV-WINDOW", RECV_WINDOW);
        let r = self.transport.send(req, Some(c)).await?;
        let status = r.status;
        let t = r.text();
        // Bybit answers 403 from the US and mainland China (CloudFront "block access from your country").
        if status == 451 || (status == 403 && t.contains("country")) {
            return Err(ExchangeError::Restricted);
        }
        let v: Value = serde_json::from_str(&t)
            .map_err(|_| ExchangeError::Refused(format!("Bybit HTTP {status}")))?;
        if int(&v, "retCode") != 0 {
            return Err(ExchangeError::Refused(format!(
                "Bybit {} {}",
                text(&v, "retCode"),
                text(&v, "retMsg")
            )));
        }
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Every page of a cursor-paged list.
    async fn bybit_all(
        &self,
        c: &dyn Keys,
        path: &str,
        q: &[(&str, String)],
        max_pages: usize,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut out = Vec::new();
        let mut cursor = String::new();
        for _ in 0..max_pages {
            let mut qq = q.to_vec();
            if !cursor.is_empty() {
                qq.push(("cursor", cursor.clone()));
            }
            let r = self.bybit_get(c, path, &qq).await?;
            if let Some(a) = r.get("list").and_then(Value::as_array) {
                out.extend(a.iter().cloned());
            }
            cursor = text(&r, "nextPageCursor");
            if cursor.is_empty() {
                break;
            }
        }
        Ok(out)
    }

    pub async fn bybit_check(&self, c: &dyn Keys) -> Result<KeyCheck, ExchangeError> {
        let r = self.bybit_get(c, "/v5/user/query-api", &[]).await?;
        Ok(bybit_key_check(&r))
    }

    /// Transaction-log rows and the ids of maker and liquidation executions, in 7-day windows.
    pub async fn bybit_history(
        &self,
        c: &dyn Keys,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<(Vec<Value>, HashSet<String>, HashSet<String>), ExchangeError> {
        let mut rows = Vec::new();
        let mut makers = HashSet::new();
        let mut liqs = HashSet::new();
        let mut from = start_ms;
        while from < end_ms {
            let to = (from + WEEK - 1).min(end_ms);
            let w = [("startTime", from.to_string()), ("endTime", to.to_string())];
            let mut q = vec![
                ("accountType", "UNIFIED".to_string()),
                ("category", "linear".to_string()),
                ("limit", "50".to_string()),
            ];
            q.extend(w.iter().cloned());
            rows.extend(
                self.bybit_all(c, "/v5/account/transaction-log", &q, 200)
                    .await?,
            );
            let mut q = vec![
                ("category", "linear".to_string()),
                ("limit", "100".to_string()),
            ];
            q.extend(w.iter().cloned());
            for e in self.bybit_all(c, "/v5/execution/list", &q, 200).await? {
                if e.get("isMaker").and_then(Value::as_bool) == Some(true) {
                    makers.insert(text(&e, "execId"));
                }
                if text(&e, "execType") == "BustTrade" {
                    liqs.insert(text(&e, "execId"));
                }
            }
            from = to + 1;
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Ok((rows, makers, liqs))
    }

    pub async fn bybit_view(
        &self,
        c: &dyn Keys,
        account: i64,
    ) -> Result<AccountView, ExchangeError> {
        let q_pos = |coin: &str| {
            vec![
                ("category", "linear".to_string()),
                ("settleCoin", coin.to_string()),
                ("limit", "200".into()),
            ]
        };
        let q_ord = |coin: &str, filter: &str| {
            vec![
                ("category", "linear".to_string()),
                ("settleCoin", coin.to_string()),
                ("orderFilter", filter.to_string()),
                ("limit", "50".to_string()),
            ]
        };
        let (qu_pos, qu_stop, qu_ord) = (
            q_pos("USDT"),
            q_ord("USDT", "StopOrder"),
            q_ord("USDT", "Order"),
        );
        let (qc_pos, qc_stop, qc_ord) = (
            q_pos("USDC"),
            q_ord("USDC", "StopOrder"),
            q_ord("USDC", "Order"),
        );
        let (ru_pos, ru_stop, ru_ord, rc_pos, rc_stop, rc_ord) = tokio::try_join!(
            self.bybit_all(c, "/v5/position/list", &qu_pos, 5),
            self.bybit_all(c, "/v5/order/realtime", &qu_stop, 10),
            self.bybit_all(c, "/v5/order/realtime", &qu_ord, 10),
            self.bybit_all(c, "/v5/position/list", &qc_pos, 5),
            self.bybit_all(c, "/v5/order/realtime", &qc_stop, 10),
            self.bybit_all(c, "/v5/order/realtime", &qc_ord, 10),
        )?;
        let mut raw = ru_pos;
        raw.extend(rc_pos);
        let mut conditional = ru_stop;
        conditional.extend(rc_stop);
        let mut plain = ru_ord;
        plain.extend(rc_ord);
        let positions = bybit_positions(&raw, account);
        let stops = bybit_stops(&raw, &conditional, &positions, account);
        Ok(AccountView {
            orders: bybit_orders(&plain, account),
            stops,
            positions,
        })
    }

    /// Trade results, fees and funding since `start_ms` (`change` = cash flow + funding − fee).
    pub async fn bybit_realized_since(
        &self,
        c: &dyn Keys,
        start_ms: i64,
        now_ms: i64,
    ) -> Result<f64, ExchangeError> {
        let q = [
            ("accountType", "UNIFIED".to_string()),
            ("category", "linear".to_string()),
            ("startTime", start_ms.to_string()),
            (
                "endTime",
                now_ms
                    .max(start_ms + 1)
                    .min(start_ms + WEEK - 1)
                    .to_string(),
            ),
            ("limit", "50".to_string()),
        ];
        let rows = self
            .bybit_all(c, "/v5/account/transaction-log", &q, 100)
            .await?;
        Ok(rows
            .iter()
            .filter(|r| is_fill_type(&text(r, "type")) || text(r, "type") == "SETTLEMENT")
            .map(|r| num(r, "change"))
            .sum())
    }

    pub async fn bybit_close_result(
        &self,
        c: &dyn Keys,
        symbol: &str,
        opened_ms: i64,
        now_ms: i64,
    ) -> Result<Option<CloseResult>, ExchangeError> {
        let since = opened_ms - 60_000;
        let q = [
            ("category", "linear".to_string()),
            ("symbol", symbol.to_string()),
            ("startTime", since.max(now_ms - WEEK + 1).to_string()),
            ("endTime", now_ms.to_string()),
            ("limit", "100".to_string()),
        ];
        let rows = self.bybit_all(c, "/v5/position/closed-pnl", &q, 5).await?;
        Ok(bybit_close_of(&rows, since))
    }
}

fn order_status(s: &str) -> &'static str {
    match s {
        "New" => "new",
        "PartiallyFilled" => "partial",
        "Filled" => "filled",
        "Cancelled" | "Deactivated" | "Rejected" | "PartiallyFilledCanceled" => "canceled",
        _ => "other",
    }
}

/// Events from one private-stream message.
pub fn bybit_events(m: &Value) -> Vec<Event> {
    let topic = text(m, "topic");
    let data = m
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if topic.starts_with("order") {
        let mut out = Vec::new();
        let mut algo = false;
        for o in &data {
            if !text(o, "stopOrderType").is_empty() {
                algo = true;
            }
            let create = text(o, "createType");
            out.push(Event::Order(OrderEvent {
                ts: int(o, "updatedTime"),
                inst: text(o, "symbol"),
                side: text(o, "side").to_ascii_lowercase(),
                status: order_status(&text(o, "orderStatus")).into(),
                kind: text(o, "orderType").to_ascii_lowercase(),
                px: num(o, "price"),
                qty: num(o, "qty"),
                filled: num(o, "cumExecQty"),
                avg: num(o, "avgPrice"),
                reduce_only: o
                    .get("reduceOnly")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                pnl: num(o, "closedPnl"),
                liquidation: create.contains("Liq")
                    || create.contains("TakeOver")
                    || create.contains("Adl"),
                id: text(o, "orderId"),
            }));
        }
        if algo {
            out.push(Event::AlgoChanged);
        }
        return out;
    }
    if topic.starts_with("position") {
        let mut out = Vec::new();
        for p in &data {
            let inst = text(p, "symbol");
            if inst.is_empty() {
                continue;
            }
            let cat = text(p, "category");
            if !cat.is_empty() && !cat.eq_ignore_ascii_case("linear") {
                continue;
            }
            let idx = int(p, "positionIdx");
            let one_way = idx == 0;
            let side = text(p, "side");
            let dir = match idx {
                1 => Some(Dir::Long),
                2 => Some(Dir::Short),
                _ if side == "Buy" => Some(Dir::Long),
                _ if side == "Sell" => Some(Dir::Short),
                _ => None,
            };
            let entry = {
                let e = num(p, "entryPrice");
                if e > 0.0 {
                    e
                } else {
                    num(p, "avgPrice")
                }
            };
            let opened = {
                let t = int(p, "createdTime");
                if t > 0 {
                    t
                } else {
                    int(p, "openTime")
                }
            };
            out.push(Event::Position(PositionEvent {
                inst,
                dir,
                one_way,
                qty: num(p, "size"),
                entry,
                mark: num(p, "markPrice"),
                upl: num(p, "unrealisedPnl"),
                notional: num(p, "positionValue"),
                opened_ms: (opened > 0).then_some(opened),
            }));
        }
        return if out.is_empty() {
            vec![Event::AccountChanged]
        } else {
            out
        };
    }
    if topic.starts_with("execution") {
        return vec![Event::AccountChanged];
    }
    Vec::new()
}

/// One Bybit private connection. Returns when it drops.
pub async fn bybit_stream(
    client: &Client,
    url: &str,
    c: &dyn Keys,
    tx: &mpsc::Sender<Event>,
) -> Result<(), StreamError> {
    let mut ws = timeout(Duration::from_secs(15), client.transport.ws(url))
        .await
        .map_err(|e| StreamError::Connect(e.to_string()))??;
    let expires = chrono::Utc::now().timestamp_millis() + 10_000;
    let sig = hex::encode(
        c.hmac_sha256(format!("GET/realtime{expires}").as_bytes())
            .await?,
    );
    ws.send(json!({"op": "auth", "args": [c.key(), expires, sig]}).to_string())
        .await?;
    let mut authed = false;
    for _ in 0..5 {
        let Some(m) = timeout(Duration::from_secs(15), ws.recv())
            .await
            .map_err(|e| StreamError::Connect(e.to_string()))?
        else {
            break;
        };
        let Ok(v) = serde_json::from_str::<Value>(&frame_text(m?)) else {
            continue;
        };
        if text(&v, "op") == "auth" {
            if v.get("success").and_then(Value::as_bool) == Some(true) {
                authed = true;
                break;
            }
            return Err(StreamError::Refused(format!(
                "Bybit login: {}",
                text(&v, "ret_msg")
            )));
        }
    }
    if !authed {
        return Err(StreamError::Refused("Bybit login: no reply".into()));
    }
    ws.send(json!({"op": "subscribe", "args": ["order", "position", "execution"]}).to_string())
        .await?;
    loop {
        match timeout(Duration::from_secs(20), ws.recv()).await {
            Err(_) => ws.send(r#"{"op":"ping"}"#.into()).await?,
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(t.as_str()) else {
                        continue;
                    };
                    if text(&v, "op") == "subscribe"
                        && v.get("success").and_then(Value::as_bool) == Some(false)
                    {
                        return Err(StreamError::Refused(format!(
                            "Bybit stream: {}",
                            text(&v, "ret_msg")
                        )));
                    }
                    for e in bybit_events(&v) {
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
    fn key_check() {
        let ok = bybit_key_check(&json!({"readOnly": 1, "uta": 1, "ips": ["1.2.3.4"]}));
        assert!(ok.read_only && ok.ip_restricted == Some(true));
        let bad = bybit_key_check(&json!({"readOnly": 0, "uta": 0, "ips": ["*"]}));
        assert!(!bad.read_only && bad.ip_restricted == Some(false));
        assert_eq!(
            bad.codes(),
            [ProblemCode::NotReadOnly, ProblemCode::UnifiedOnly]
        );
        assert!(bad.texts()[0].contains("\"Read-Only\" selected"));
        assert!(bad.problems[0]
            .text_in("zh")
            .contains("勾选“只读”（Read-Only）"));
    }

    #[test]
    fn signature_is_hex_hmac() {
        // HMAC-SHA256("secret", "msg"), checked independently.
        assert_eq!(
            bybit_sign("secret", "msg"),
            "fe4f9c418f683f034f6af90d1dd5b86ac0355dd96332c59cc74598d0736107f6"
        );
    }

    #[test]
    fn transaction_log_to_trades() {
        let rows = [
            json!({"id": "1", "symbol": "BTCUSDT", "type": "TRADE", "side": "Buy", "qty": "0.1", "tradePrice": "60000", "fee": "3.3", "cashFlow": "0", "funding": "0",
                   "transactionTime": "1000", "tradeId": "t1", "orderId": "o1"}),
            json!({"id": "2", "symbol": "BTCUSDT", "type": "SETTLEMENT", "side": "None", "qty": "0", "tradePrice": "0", "fee": "0", "cashFlow": "0", "funding": "-0.6",
                   "transactionTime": "2000", "tradeId": "", "orderId": ""}),
            json!({"id": "3", "symbol": "BTCUSDT", "type": "TRADE", "side": "Sell", "qty": "0.1", "tradePrice": "61000", "fee": "-0.5", "cashFlow": "100", "funding": "0",
                   "transactionTime": "3000", "tradeId": "t2", "orderId": "o2"}),
            json!({"id": "4", "symbol": "", "type": "TRANSFER_IN", "side": "None", "qty": "0", "transactionTime": "4000"}),
        ];
        let makers: HashSet<String> = ["t2".to_string()].into();
        let fills: Vec<Fill> = rows.iter().filter_map(|r| bybit_fill(r, &makers)).collect();
        assert_eq!(fills.len(), 2);
        assert!(fills[1].maker && !fills[0].maker);
        let income: Vec<Income> = rows
            .iter()
            .filter_map(|r| bybit_income(r, &HashSet::new()))
            .map(|(i, _)| i)
            .collect();
        let t = sealpilot_core::build_trips(&fills, &income);
        assert_eq!(t.len(), 1);
        assert_eq!(
            (t[0].dir, t[0].gross, t[0].funding),
            (Dir::Long, 100.0, -0.6)
        );
        assert!(
            (t[0].fee - (-3.3 + 0.5)).abs() < 1e-9,
            "rebate counts as income: {}",
            t[0].fee
        );
        assert!(!t[0].liquidated);
    }

    #[test]
    fn stops_are_not_counted_twice() {
        let raw = vec![
            json!({"symbol": "ETHUSDT", "side": "Buy", "size": "2", "avgPrice": "2000", "markPrice": "2100", "unrealisedPnl": "200",
            "positionValue": "4200", "leverage": "5", "liqPrice": "1700", "stopLoss": "1900", "positionIdx": 0, "openTime": "0"}),
        ];
        let ps = bybit_positions(&raw, 1);
        assert_eq!((ps[0].dir, ps[0].opened_ms), (Dir::Long, None));
        let cond = vec![
            json!({"symbol": "ETHUSDT", "side": "Sell", "stopOrderType": "StopLoss", "orderStatus": "Untriggered", "triggerPrice": "1900", "qty": "0", "reduceOnly": true}),
            json!({"symbol": "ETHUSDT", "side": "Sell", "stopOrderType": "PartialStopLoss", "orderStatus": "Untriggered", "triggerPrice": "1950", "qty": "1", "reduceOnly": true}),
            json!({"symbol": "ETHUSDT", "side": "Sell", "stopOrderType": "PartialTakeProfit", "orderStatus": "Untriggered", "triggerPrice": "2500", "qty": "1", "reduceOnly": true}),
        ];
        let s = bybit_stops(&raw, &cond, &ps, 1);
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].trigger, s[0].frac), (1900.0, 1.0));
        assert_eq!((s[1].trigger, s[1].frac), (1950.0, 0.5));
    }

    #[test]
    fn close_result_and_stream() {
        let rows = vec![
            json!({"symbol": "ETHUSDT", "closedPnl": "-50", "execType": "BustTrade", "updatedTime": "5000"}),
        ];
        assert_eq!(
            bybit_close_of(&rows, 1000),
            Some(CloseResult {
                pnl: -50.0,
                liquidated: true
            })
        );
        assert_eq!(bybit_close_of(&rows, 9000), None);
        let m = json!({"topic": "order", "data": [{"symbol": "ETHUSDT", "side": "Sell", "orderStatus": "Filled", "orderType": "Market", "price": "0",
            "qty": "2", "cumExecQty": "2", "avgPrice": "1700", "reduceOnly": true, "closedPnl": "-600", "createType": "CreateByLiq", "orderId": "x",
            "stopOrderType": "", "updatedTime": "7"}]});
        let e = bybit_events(&m);
        let Event::Order(o) = &e[0] else { panic!() };
        assert!(o.liquidation && o.status == "filled" && o.side == "sell");
        assert_eq!(
            bybit_events(&json!({"topic": "position", "data": []})),
            vec![Event::AccountChanged]
        );
        assert_eq!(
            bybit_events(&json!({"topic": "position", "data": [{}]})),
            vec![Event::AccountChanged]
        );
        let pos_msg = json!({"topic": "position", "data": [{
            "category": "linear", "symbol": "BTCUSDT", "positionIdx": 1, "side": "Buy",
            "size": "0.5", "entryPrice": "97000", "markPrice": "97500", "unrealisedPnl": "250",
            "positionValue": "48750", "createdTime": "1700000000000"
        }]});
        let Event::Position(p) = &bybit_events(&pos_msg)[0] else {
            panic!()
        };
        assert_eq!(
            (
                p.inst.as_str(),
                p.dir,
                p.one_way,
                p.qty,
                p.entry,
                p.mark,
                p.upl
            ),
            (
                "BTCUSDT",
                Some(Dir::Long),
                false,
                0.5,
                97000.0,
                97500.0,
                250.0
            )
        );
        let pos_close = json!({"topic": "position", "data": [{
            "category": "linear", "symbol": "BTCUSDT", "positionIdx": 0, "side": "", "size": "0"
        }]});
        let Event::Position(pc) = &bybit_events(&pos_close)[0] else {
            panic!()
        };
        assert_eq!((pc.dir, pc.one_way, pc.qty), (None, true, 0.0));
    }
}
