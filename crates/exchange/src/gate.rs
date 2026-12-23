//! Gate API v4, USDT perpetual futures. GET requests only. Sizes are in contracts: × quanto_multiplier for coins.

use crate::history::{int, num, text};
use crate::live::{AccountView, CloseResult};
use crate::stream::{Event, OrderEvent, PositionEvent, StreamError};
use crate::{
    encode_query, Client, ExchangeError, HttpRequest, KeyCheck, KeyProblem, Keys, ProblemCode,
    WsFrame,
};
use hmac::{Hmac, KeyInit, Mac};
use sealpilot_core::live::{Order, Position, Stop};
use sealpilot_core::trips::base_of;
use sealpilot_core::{Dir, Fill, PosSide, Side, Trip};
use serde_json::{json, Value};
use sha2::{Digest, Sha512};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::timeout;

pub const GATE_WS: &str = "wss://fx-ws.gateio.ws/v4/ws/usdt";
const PREFIX: &str = "/api/v4";
/// Contract multipliers are re-read after this long.
const MULT_TTL_MS: i64 = 6 * 3_600_000;

pub type Multipliers = HashMap<String, f64>;

pub fn gate_sign(secret: &str, payload: &str) -> String {
    let mut m = Hmac::<Sha512>::new_from_slice(secret.as_bytes()).expect("hmac key");
    m.update(payload.as_bytes());
    hex::encode(m.finalize().into_bytes())
}

/// The string Gate signs for a REST request with an empty body.
pub fn gate_payload(method: &str, path: &str, qs: &str, ts: &str) -> String {
    let body_hash = hex::encode(Sha512::digest(b""));
    format!("{method}\n{PREFIX}{path}\n{qs}\n{body_hash}\n{ts}")
}

/// Find this key among the account's keys (Gate shows them masked, "c5dcfbf1f3a7*****") and check every permission.
pub fn gate_key_check(keys: &Value, key: &str) -> KeyCheck {
    let empty = Vec::new();
    let all = keys.as_array().unwrap_or(&empty);
    let found = all
        .iter()
        .find(|k| {
            let masked = text(k, "key");
            let prefix = masked.trim_end_matches('*');
            !prefix.is_empty() && key.starts_with(prefix)
        })
        .or(if all.len() == 1 { all.first() } else { None });
    let mut problems = Vec::new();
    let mut ip_restricted = None;
    match found {
        None => problems.push(KeyProblem::new("gate", ProblemCode::KeyNotListed)),
        Some(k) => {
            let writable: Vec<String> = k
                .get("perms")
                .and_then(Value::as_array)
                .unwrap_or(&empty)
                .iter()
                .filter(|p| p.get("read_only").and_then(Value::as_bool) != Some(true))
                .map(|p| text(p, "name"))
                .collect();
            if !writable.is_empty() {
                problems.push(KeyProblem::with(
                    "gate",
                    ProblemCode::ExtraPermissions,
                    writable.join(", "),
                ));
            }
            let ips = k
                .get("ip_whitelist")
                .and_then(Value::as_array)
                .map(|a| a.len())
                .unwrap_or(0);
            ip_restricted = Some(ips > 0);
        }
    }
    KeyCheck {
        read_only: problems.is_empty(),
        problems,
        account_kind: "gate".into(),
        ip_restricted,
    }
}

/// "BTC_USDT" → "BTC".
fn base(contract: &str) -> String {
    contract.split('_').next().map(base_of).unwrap_or_default()
}

fn mult(m: &Multipliers, contract: &str) -> f64 {
    m.get(contract).copied().filter(|x| *x > 0.0).unwrap_or(1.0)
}

/// Gate times are seconds, sometimes with a fraction.
fn ms(v: &Value, k: &str) -> i64 {
    (num(v, k) * 1000.0).round() as i64
}

/// A closed position from `position_close`.
pub fn gate_trip(r: &Value, m: &Multipliers) -> Trip {
    let contract = text(r, "contract");
    let dir = if text(r, "side") == "short" {
        Dir::Short
    } else {
        Dir::Long
    };
    let (entry, exit) = if dir == Dir::Long {
        (num(r, "long_price"), num(r, "short_price"))
    } else {
        (num(r, "short_price"), num(r, "long_price"))
    };
    let max_qty = num(r, "max_size").abs() * mult(m, &contract);
    let opened = int(r, "first_open_time") * 1000;
    let closed = ms(r, "time");
    Trip {
        key: format!("{contract}:{}:{closed}", text(r, "side")),
        base: base(&contract),
        inst: contract,
        dir,
        opened_ms: if opened > 0 { opened } else { closed },
        closed_ms: closed,
        entry_px: entry,
        exit_px: exit,
        max_qty,
        notional: max_qty * entry,
        gross: num(r, "pnl_pnl"),
        fee: num(r, "pnl_fee"),
        funding: num(r, "pnl_fund"),
        net: num(r, "pnl"),
        liquidated: text(r, "text").to_ascii_lowercase().contains("liq"),
        carried: opened <= 0,
        leverage: None,
        facts: None,
    }
}

pub fn gate_fill(r: &Value, m: &Multipliers) -> Fill {
    let contract = text(r, "contract");
    let size = num(r, "size");
    Fill {
        qty: size.abs() * mult(m, &contract),
        inst: contract,
        ts: ms(r, "create_time"),
        side: if size > 0.0 { Side::Buy } else { Side::Sell },
        pos_side: PosSide::Both,
        px: num(r, "price"),
        // Gate: fee is positive for a cost, negative for a rebate.
        fee: -num(r, "fee"),
        realized: 0.0,
        maker: text(r, "role") == "maker",
        trade_id: {
            let id = text(r, "trade_id");
            if id.is_empty() {
                text(r, "id")
            } else {
                id
            }
        },
        order_id: text(r, "order_id"),
    }
}

pub fn gate_positions(list: &[Value], m: &Multipliers, account: i64) -> Vec<Position> {
    list.iter()
        .filter(|p| num(p, "size") != 0.0)
        .map(|p| {
            let contract = text(p, "contract");
            let size = num(p, "size");
            let dir = match text(p, "mode").as_str() {
                "dual_long" => Dir::Long,
                "dual_short" => Dir::Short,
                _ if size > 0.0 => Dir::Long,
                _ => Dir::Short,
            };
            let lev = match num(p, "leverage") {
                l if l > 0.0 => l,
                _ => num(p, "cross_leverage_limit"),
            };
            let liq = num(p, "liq_price");
            let opened = int(p, "open_time");
            Position {
                account,
                base: base(&contract),
                qty: size.abs() * mult(m, &contract),
                inst: contract,
                dir,
                entry: num(p, "entry_price"),
                mark: num(p, "mark_price"),
                upl: num(p, "unrealised_pnl"),
                notional: num(p, "value"),
                opened_ms: (opened > 0).then_some(opened * 1000),
                leverage: (lev > 0.0).then_some(lev),
                liq_px: (liq > 0.0).then_some(liq),
            }
        })
        .collect()
}

/// Price-triggered orders that close part or all of a position on its losing side.
pub fn gate_stops(
    orders: &[Value],
    positions: &[Position],
    m: &Multipliers,
    account: i64,
) -> Vec<Stop> {
    let mut out = Vec::new();
    for o in orders {
        let init = o.get("initial").cloned().unwrap_or(Value::Null);
        let trig = o.get("trigger").cloned().unwrap_or(Value::Null);
        let contract = text(&init, "contract");
        let size = num(&init, "size");
        let ot = text(o, "order_type");
        let closes = if ot.contains("close-long") {
            Some(Dir::Long)
        } else if ot.contains("close-short") {
            Some(Dir::Short)
        } else {
            let reduce = init
                .get("reduce_only")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || init
                    .get("is_reduce_only")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                || init.get("close").and_then(Value::as_bool).unwrap_or(false)
                || init
                    .get("is_close")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            // A reduce-only sell closes a long, a buy closes a short.
            (reduce && size != 0.0).then_some(if size < 0.0 { Dir::Long } else { Dir::Short })
        };
        let Some(dir) = closes else { continue };
        let Some(p) = positions
            .iter()
            .find(|p| p.inst == contract && p.dir == dir)
        else {
            continue;
        };
        let tp = num(&trig, "price");
        let losing = match dir {
            Dir::Long => tp > 0.0 && tp < p.mark,
            Dir::Short => tp > p.mark,
        };
        if losing {
            let frac = if size == 0.0 {
                1.0
            } else {
                (size.abs() * mult(m, &contract) / p.qty).min(1.0)
            };
            out.push(Stop {
                account,
                inst: contract,
                dir,
                trigger: tp,
                frac,
            });
        }
    }
    out
}

pub fn gate_orders(list: &[Value], m: &Multipliers, account: i64) -> Vec<Order> {
    list.iter()
        .map(|o| {
            let contract = text(o, "contract");
            let size = num(o, "size");
            let left = num(o, "left");
            Order {
                account,
                qty: (if left != 0.0 { left } else { size }).abs() * mult(m, &contract),
                inst: contract,
                side: if size > 0.0 { "buy" } else { "sell" }.into(),
                dir: None,
                px: num(o, "price"),
                kind: if num(o, "price") == 0.0 {
                    "market"
                } else {
                    "limit"
                }
                .into(),
                reduce_only: o
                    .get("is_reduce_only")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                id: text(o, "id"),
            }
        })
        .collect()
}

pub fn gate_close_of(rows: &[Value], dir: Dir, since_ms: i64) -> Option<CloseResult> {
    let want = if dir == Dir::Long { "long" } else { "short" };
    rows.iter()
        .filter(|r| text(r, "side") == want && ms(r, "time") >= since_ms)
        .max_by_key(|r| ms(r, "time"))
        .map(|r| CloseResult {
            pnl: num(r, "pnl"),
            liquidated: text(r, "text").to_ascii_lowercase().contains("liq"),
        })
}

impl Client {
    pub async fn gate_get(
        &self,
        c: &dyn Keys,
        path: &str,
        q: &[(&str, String)],
    ) -> Result<Value, ExchangeError> {
        let qs = encode_query(q);
        let ts = chrono::Utc::now().timestamp().to_string();
        let sign = hex::encode(
            c.hmac_sha512(gate_payload("GET", path, &qs, &ts).as_bytes())
                .await?,
        );
        let url = if qs.is_empty() {
            format!("{}{PREFIX}{path}", self.gate_base)
        } else {
            format!("{}{PREFIX}{path}?{qs}", self.gate_base)
        };
        let req = HttpRequest::get(url)
            .header("KEY", c.key())
            .header("Timestamp", ts)
            .header("SIGN", sign)
            .header("Accept", "application/json");
        let r = self.transport.send(req, Some(c)).await?;
        let status = r.status;
        if status == 451 {
            return Err(ExchangeError::Restricted);
        }
        let t = r.text();
        let v: Value = serde_json::from_str(&t)
            .map_err(|_| ExchangeError::Refused(format!("Gate HTTP {status}")))?;
        if !(200..300).contains(&status) {
            return Err(ExchangeError::Refused(format!(
                "Gate {} {}",
                text(&v, "label"),
                text(&v, "message")
            )));
        }
        Ok(v)
    }

    /// Every page of an offset-paged list.
    async fn gate_all(
        &self,
        c: &dyn Keys,
        path: &str,
        q: &[(&str, String)],
        limit: usize,
        max_pages: usize,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut out = Vec::new();
        for page in 0..max_pages {
            let mut qq = q.to_vec();
            qq.push(("limit", limit.to_string()));
            qq.push(("offset", (page * limit).to_string()));
            let rows = self
                .gate_get(c, path, &qq)
                .await?
                .as_array()
                .cloned()
                .unwrap_or_default();
            let n = rows.len();
            out.extend(rows);
            if n < limit {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(out)
    }

    /// Contract multipliers (public), cached for a few hours.
    pub async fn gate_multipliers(&self) -> Result<Multipliers, ExchangeError> {
        let now = chrono::Utc::now().timestamp_millis();
        if let Some((at, m)) = self.gate_mult.lock().expect("gate cache").as_ref() {
            if now - at < MULT_TTL_MS {
                return Ok(m.clone());
            }
        }
        let r = self
            .transport
            .send(
                HttpRequest::get(format!("{}{PREFIX}/futures/usdt/contracts", self.gate_base)),
                None,
            )
            .await?;
        let v: Value =
            serde_json::from_slice(&r.body).map_err(|e| ExchangeError::Network(e.to_string()))?;
        let m: Multipliers = v
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|c| (text(c, "name"), num(c, "quanto_multiplier")))
                    .collect()
            })
            .unwrap_or_default();
        if m.is_empty() {
            return Err(ExchangeError::Missing("Gate contracts"));
        }
        *self.gate_mult.lock().expect("gate cache") = Some((now, m.clone()));
        Ok(m)
    }

    pub async fn gate_check(&self, c: &dyn Keys) -> Result<KeyCheck, ExchangeError> {
        match self.gate_get(c, "/account/main_keys", &[]).await {
            Ok(keys) => Ok(gate_key_check(&keys, c.key())),
            // FORBIDDEN means the key works but may not read its own details; anything else (bad key, IP) is passed on.
            Err(ExchangeError::Refused(m))
                if m.contains("FORBIDDEN") && !m.contains("IP_FORBIDDEN") =>
            {
                Ok(KeyCheck {
                    read_only: false,
                    problems: vec![KeyProblem::with("gate", ProblemCode::PermissionsHidden, m)],
                    account_kind: "gate".into(),
                    ip_restricted: None,
                })
            }
            Err(e) => Err(e),
        }
    }

    /// Closed positions between two times (ms), oldest pages first.
    pub async fn gate_position_closes(
        &self,
        c: &dyn Keys,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<Value>, ExchangeError> {
        let q = [
            ("from", (from_ms / 1000).to_string()),
            ("to", (to_ms / 1000).to_string()),
        ];
        self.gate_all(c, "/futures/usdt/position_close", &q, 100, 200)
            .await
    }

    /// Fills between two times (ms), in 30-day windows.
    pub async fn gate_fills(
        &self,
        c: &dyn Keys,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut out = Vec::new();
        let mut from = from_ms;
        while from < to_ms {
            let to = (from + 30 * 86_400_000).min(to_ms);
            let q = [
                ("from", (from / 1000).to_string()),
                ("to", (to / 1000).to_string()),
            ];
            out.extend(
                self.gate_all(c, "/futures/usdt/my_trades_timerange", &q, 1000, 50)
                    .await?,
            );
            from = to;
        }
        Ok(out)
    }

    pub async fn gate_view(
        &self,
        c: &dyn Keys,
        account: i64,
    ) -> Result<AccountView, ExchangeError> {
        let q_pos = [("holding", "true".to_string())];
        let q_open = [("status", "open".to_string())];
        let (m, raw, triggers, open) = tokio::try_join!(
            self.gate_multipliers(),
            self.gate_all(c, "/futures/usdt/positions", &q_pos, 100, 5),
            self.gate_all(c, "/futures/usdt/price_orders", &q_open, 100, 5),
            self.gate_all(c, "/futures/usdt/orders", &q_open, 100, 5),
        )?;
        let positions = gate_positions(&raw, &m, account);
        Ok(AccountView {
            stops: gate_stops(&triggers, &positions, &m, account),
            orders: gate_orders(&open, &m, account),
            positions,
        })
    }

    /// Trade results, fees and funding since `start_ms`, from the futures account book.
    pub async fn gate_realized_since(
        &self,
        c: &dyn Keys,
        start_ms: i64,
    ) -> Result<f64, ExchangeError> {
        let rows = self
            .gate_all(
                c,
                "/futures/usdt/account_book",
                &[("from", (start_ms / 1000).to_string())],
                100,
                50,
            )
            .await?;
        Ok(rows
            .iter()
            .filter(|r| {
                matches!(
                    text(r, "type").as_str(),
                    "pnl" | "fee" | "fund" | "point_fee"
                )
            })
            .map(|r| num(r, "change"))
            .sum())
    }

    pub async fn gate_close_result(
        &self,
        c: &dyn Keys,
        contract: &str,
        dir: Dir,
        opened_ms: i64,
    ) -> Result<Option<CloseResult>, ExchangeError> {
        let since = opened_ms - 60_000;
        let q = [
            ("contract", contract.to_string()),
            ("from", (since / 1000).to_string()),
        ];
        let rows = self
            .gate_all(c, "/futures/usdt/position_close", &q, 100, 2)
            .await?;
        Ok(gate_close_of(&rows, dir, since))
    }
}

/// Events from one futures-stream message.
pub fn gate_events(m: &Value, mults: &Multipliers) -> Vec<Event> {
    if text(m, "event") != "update" {
        return Vec::new();
    }
    let rows = m
        .get("result")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    match text(m, "channel").as_str() {
        "futures.orders" => rows
            .iter()
            .map(|o| {
                let contract = text(o, "contract");
                let k = mult(mults, &contract);
                let size = num(o, "size");
                let left = num(o, "left");
                let finish = text(o, "finish_as");
                let liq = o.get("is_liq").and_then(Value::as_bool).unwrap_or(false)
                    || finish == "liquidated"
                    || finish == "auto_deleveraged";
                let status = if text(o, "status") == "open" {
                    if left == size {
                        "new"
                    } else {
                        "partial"
                    }
                } else if finish == "filled" || liq || (left == 0.0 && size != 0.0) {
                    "filled"
                } else if finish.contains("cancel") {
                    "canceled"
                } else {
                    "other"
                };
                Event::Order(OrderEvent {
                    ts: int(o, "update_time").max(int(o, "create_time_ms")),
                    inst: contract,
                    side: if size > 0.0 { "buy" } else { "sell" }.into(),
                    status: status.into(),
                    kind: if num(o, "price") == 0.0 {
                        "market"
                    } else {
                        "limit"
                    }
                    .into(),
                    px: num(o, "price"),
                    qty: size.abs() * k,
                    filled: (size - left).abs() * k,
                    avg: num(o, "fill_price"),
                    reduce_only: o
                        .get("is_reduce_only")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    pnl: 0.0,
                    liquidation: liq,
                    id: text(o, "id"),
                })
            })
            .collect(),
        "futures.autoorders" => vec![Event::AlgoChanged],
        "futures.positions" => {
            let mut out = Vec::new();
            for p in &rows {
                let contract = text(p, "contract");
                if contract.is_empty() {
                    continue;
                }
                let size = num(p, "size");
                let mode = text(p, "mode");
                let one_way = !matches!(mode.as_str(), "dual_long" | "dual_short");
                let dir = match mode.as_str() {
                    "dual_long" => Some(Dir::Long),
                    "dual_short" => Some(Dir::Short),
                    _ if size > 0.0 => Some(Dir::Long),
                    _ if size < 0.0 => Some(Dir::Short),
                    _ => None,
                };
                let opened = int(p, "open_time");
                out.push(Event::Position(PositionEvent {
                    qty: size.abs() * mult(mults, &contract),
                    inst: contract,
                    dir,
                    one_way,
                    entry: num(p, "entry_price"),
                    mark: num(p, "mark_price"),
                    upl: num(p, "unrealised_pnl"),
                    notional: num(p, "value").abs(),
                    opened_ms: (opened > 0).then_some(opened * 1000),
                }));
            }
            if out.is_empty() {
                vec![Event::AccountChanged]
            } else {
                out
            }
        }
        "futures.liquidates" | "futures.usertrades" => {
            vec![Event::AccountChanged]
        }
        _ => Vec::new(),
    }
}

impl Client {
    async fn gate_user_id(&self, c: &dyn Keys) -> Result<String, ExchangeError> {
        let d = self.gate_get(c, "/account/detail", &[]).await?;
        let id = text(&d, "user_id");
        if id.is_empty() {
            return Err(ExchangeError::Missing("Gate user id"));
        }
        Ok(id)
    }
}

/// One Gate futures connection. Returns when it drops.
pub async fn gate_stream(
    client: &Client,
    url: &str,
    c: &dyn Keys,
    tx: &mpsc::Sender<Event>,
) -> Result<(), StreamError> {
    let uid = client.gate_user_id(c).await?;
    let mults = client.gate_multipliers().await?;
    let mut ws = timeout(Duration::from_secs(15), client.transport.ws(url))
        .await
        .map_err(|e| StreamError::Connect(e.to_string()))??;
    for ch in ["futures.orders", "futures.autoorders", "futures.positions"] {
        let t = chrono::Utc::now().timestamp();
        let sign = hex::encode(
            c.hmac_sha512(format!("channel={ch}&event=subscribe&time={t}").as_bytes())
                .await?,
        );
        let frame = json!({"time": t, "channel": ch, "event": "subscribe", "payload": [uid, "!all"],
            "auth": {"method": "api_key", "KEY": c.key(), "SIGN": sign}});
        ws.send(frame.to_string()).await?;
    }
    loop {
        match timeout(Duration::from_secs(20), ws.recv()).await {
            Err(_) => {
                let ping =
                    json!({"time": chrono::Utc::now().timestamp(), "channel": "futures.ping"});
                ws.send(ping.to_string()).await?
            }
            Ok(None) => return Ok(()),
            Ok(Some(m)) => match m? {
                WsFrame::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(t.as_str()) else {
                        continue;
                    };
                    if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
                        return Err(StreamError::Refused(format!(
                            "Gate stream: {} {}",
                            text(e, "code"),
                            text(e, "message")
                        )));
                    }
                    for e in gate_events(&v, &mults) {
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

    fn m() -> Multipliers {
        [
            ("BTC_USDT".to_string(), 0.0001),
            ("ETH_USDT".to_string(), 0.01),
        ]
        .into()
    }

    #[tokio::test]
    async fn a_key_that_may_not_read_its_own_details_is_refused_with_advice() {
        let (c, t) = crate::fake::client();
        t.route_status(
            "/api/v4/account/main_keys",
            403,
            r#"{"label":"FORBIDDEN","message":"no permission"}"#,
        );
        let k = crate::fake::keys("k", "s", None);
        let r = c.gate_check(&k).await.unwrap();
        assert!(!r.read_only);
        assert_eq!(r.codes(), [ProblemCode::PermissionsHidden]);
        assert_eq!(
            r.problems[0].detail.as_deref(),
            Some("Gate FORBIDDEN no permission")
        );
        assert!(r.texts()[0].contains("read-only access to \"Account\""));
        assert!(r.problems[0]
            .text_in("zh")
            .starts_with("Gate 不允许查看这个 Key 的权限"));
    }

    #[test]
    fn key_check_matches_masked_key() {
        let keys = json!([
            {"key": "aaaa1111*****", "perms": [{"name": "futures", "read_only": false}], "ip_whitelist": []},
            {"key": "bbbb2222*****", "perms": [{"name": "futures", "read_only": true}, {"name": "account", "read_only": true}], "ip_whitelist": ["1.2.3.4"]},
        ]);
        let ok = gate_key_check(&keys, "bbbb2222cccc");
        assert!(ok.read_only && ok.ip_restricted == Some(true));
        let bad = gate_key_check(&keys, "aaaa1111dddd");
        assert!(!bad.read_only);
        assert_eq!(bad.codes(), [ProblemCode::ExtraPermissions]);
        assert_eq!(bad.problems[0].detail.as_deref(), Some("futures"));
        let unknown = gate_key_check(&keys, "zzzz");
        assert!(!unknown.read_only);
        assert_eq!(unknown.codes(), [ProblemCode::KeyNotListed]);
        assert!(unknown.texts()[0].starts_with("Gate did not list this key"));
    }

    #[test]
    fn signature_payload_shape() {
        let p = gate_payload(
            "GET",
            "/futures/usdt/positions",
            "holding=true",
            "1700000000",
        );
        let lines: Vec<&str> = p.split('\n').collect();
        assert_eq!(
            lines[..3],
            ["GET", "/api/v4/futures/usdt/positions", "holding=true"]
        );
        assert_eq!(lines[3].len(), 128, "hex SHA-512 of the empty body");
        assert_eq!(lines[4], "1700000000");
        assert_eq!(gate_sign("k", "x"), "38fbcb094b99f9a73d862d0cb2b01f9882259c562fbae7f3e39fe05ebf1dcb7a67580d8ca23dd2a0de710c3563d988018ae1424e5b2d2de34dd4f4ede3c7fc4c");
    }

    #[test]
    fn closed_positions_and_fills() {
        let r = json!({"time": 1700000100.5, "contract": "BTC_USDT", "side": "short", "pnl": "-12", "pnl_pnl": "-10", "pnl_fund": "-1", "pnl_fee": "-1",
            "text": "web", "max_size": "-300", "first_open_time": 1700000000, "long_price": "61000", "short_price": "60000"});
        let t = gate_trip(&r, &m());
        assert_eq!(
            (t.dir, t.entry_px, t.exit_px, t.base.as_str()),
            (Dir::Short, 60000.0, 61000.0, "BTC")
        );
        assert!((t.max_qty - 0.03).abs() < 1e-12);
        assert_eq!(
            (t.opened_ms, t.closed_ms, t.net, t.liquidated),
            (1_700_000_000_000, 1_700_000_100_500, -12.0, false)
        );
        let f = gate_fill(
            &json!({"trade_id": "9", "create_time": 1700000000.25, "contract": "ETH_USDT", "order_id": "3", "size": "-150",
            "price": "2000", "role": "maker", "fee": "-0.1"}),
            &m(),
        );
        assert_eq!(
            (f.side, f.qty, f.ts, f.fee, f.maker),
            (Side::Sell, 1.5, 1_700_000_000_250, 0.1, true)
        );
        let liq = json!({"time": 5, "contract": "BTC_USDT", "side": "long", "pnl": "-90", "text": "liquidation"});
        assert_eq!(
            gate_close_of(&[liq], Dir::Long, 0),
            Some(CloseResult {
                pnl: -90.0,
                liquidated: true
            })
        );
    }

    #[test]
    fn positions_stops_orders() {
        let raw = vec![
            json!({"contract": "ETH_USDT", "size": "200", "mode": "single", "entry_price": "2000", "mark_price": "2100",
            "unrealised_pnl": "200", "value": "4200", "leverage": "0", "cross_leverage_limit": "10", "liq_price": "1500", "open_time": 1700000000}),
        ];
        let ps = gate_positions(&raw, &m(), 4);
        assert_eq!(
            (ps[0].dir, ps[0].qty, ps[0].leverage, ps[0].opened_ms),
            (Dir::Long, 2.0, Some(10.0), Some(1_700_000_000_000))
        );
        let trig = vec![
            json!({"order_type": "close-long-position", "initial": {"contract": "ETH_USDT", "size": 0, "close": true}, "trigger": {"price": "1900", "rule": 2}}),
            json!({"order_type": "plan-close-long-position", "initial": {"contract": "ETH_USDT", "size": -100}, "trigger": {"price": "1950", "rule": 2}}),
            json!({"order_type": "close-long-position", "initial": {"contract": "ETH_USDT", "size": 0}, "trigger": {"price": "2500", "rule": 1}}),
        ];
        let s = gate_stops(&trig, &ps, &m(), 4);
        assert_eq!(s.len(), 2, "the take-profit above a long is not a stop");
        assert_eq!((s[0].frac, s[1].frac), (1.0, 0.5));
        let o = gate_orders(
            &[
                json!({"id": 1, "contract": "ETH_USDT", "size": "-50", "left": "-50", "price": "2300", "is_reduce_only": true}),
            ],
            &m(),
            4,
        );
        assert_eq!(
            (o[0].side.as_str(), o[0].qty, o[0].reduce_only),
            ("sell", 0.5, true)
        );
    }

    #[test]
    fn stream_updates() {
        let msg = json!({"channel": "futures.orders", "event": "update", "result": [{"contract": "BTC_USDT", "size": -100, "left": 0, "price": "0",
            "fill_price": "59000", "status": "finished", "finish_as": "liquidated", "is_liq": true, "is_reduce_only": true, "id": 77, "update_time": 1700000000000i64}]});
        let e = gate_events(&msg, &m());
        let Event::Order(o) = &e[0] else { panic!() };
        assert_eq!(
            (o.status.as_str(), o.side.as_str(), o.liquidation),
            ("filled", "sell", true)
        );
        assert!((o.filled - 0.01).abs() < 1e-12);
        assert_eq!(
            gate_events(
                &json!({"channel": "futures.autoorders", "event": "update", "result": []}),
                &m()
            ),
            vec![Event::AlgoChanged]
        );
        assert!(gate_events(&json!({"channel": "futures.orders", "event": "subscribe", "result": {"status": "success"}}), &m()).is_empty());
        let pos_msg = json!({"channel": "futures.positions", "event": "update", "result": [{
            "contract": "ETH_USDT", "mode": "single", "size": -25, "entry_price": "3100",
            "mark_price": "3050", "unrealised_pnl": "12.5", "value": "762.5", "open_time": 1700000000
        }]});
        let Event::Position(gp) = &gate_events(&pos_msg, &m())[0] else {
            panic!()
        };
        assert_eq!(
            (
                gp.inst.as_str(),
                gp.dir,
                gp.one_way,
                gp.entry,
                gp.mark,
                gp.upl,
                gp.opened_ms
            ),
            (
                "ETH_USDT",
                Some(Dir::Short),
                true,
                3100.0,
                3050.0,
                12.5,
                Some(1_700_000_000_000)
            )
        );
        assert!((gp.qty - 0.25).abs() < 1e-12);
        let pos_close = json!({"channel": "futures.positions", "event": "update", "result": [{
            "contract": "ETH_USDT", "mode": "single", "size": 0
        }]});
        let Event::Position(gpc) = &gate_events(&pos_close, &m())[0] else {
            panic!()
        };
        assert_eq!((gpc.dir, gpc.one_way, gpc.qty), (None, true, 0.0));
        assert_eq!(
            gate_events(
                &json!({"channel": "futures.positions", "event": "update", "result": []}),
                &m()
            ),
            vec![Event::AccountChanged]
        );
    }
}
