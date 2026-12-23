//! Bitget USDT-M perpetual futures, read-only (GET requests and a private WebSocket).
//!
//! Two account types share one API key and one signature (`timestamp + METHOD + path [+ "?" + query] + body`,
//! HMAC-SHA256, base64, with the key's passphrase in a header):
//!
//! - the classic account (`/api/v2/mix/...`, product type `USDT-FUTURES`), account kind `bitget`;
//! - the unified trading account (UTA, `/api/v3/...`, category `USDT-FUTURES`), account kind `bitget_uta`.
//!
//! The key check finds which one the key belongs to. Sizes are in the base coin on both (no contract
//! multiplier). Classic accounts report closed positions with their fees and funding (trips source `bitget`);
//! unified accounts are rebuilt from fills and funding rows (source `fills`).

use crate::history::{int, num, pause, text};
use crate::live::{AccountView, CloseResult};
use crate::stream::{frame_text, Event, OrderEvent, PositionEvent, StreamError};
use crate::{
    encode_query, Client, ExchangeError, HttpRequest, KeyCheck, KeyProblem, Keys, ProblemCode,
    WsFrame, PASSPHRASE,
};
use base64::Engine;
use sealpilot_core::live::{Order, Position, Stop};
use sealpilot_core::trips::base_of;
use sealpilot_core::{Dir, Fill, Income, IncomeKind, PosSide, Side, Trip};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::timeout;

/// Private stream of classic accounts.
pub const BITGET_WS_CLASSIC: &str = "wss://ws.bitget.com/v2/ws/private";
/// Private stream of unified trading accounts.
pub const BITGET_WS_UTA: &str = "wss://ws.bitget.com/v3/ws/private";
/// The product type / category of USDT-M futures.
const USDT_FUTURES: &str = "USDT-FUTURES";
const DAY: i64 = 86_400_000;
const WEEK: i64 = 7 * DAY;
/// Bitget keeps 90 days of fills, bills and closed positions behind the API.
pub const BITGET_HISTORY_DAYS: i64 = 90;

/// Which of Bitget's two account types an account is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitgetAccount {
    Classic,
    Unified,
}

impl BitgetAccount {
    pub fn from_kind(kind: &str) -> Option<BitgetAccount> {
        match kind {
            "bitget" => Some(Self::Classic),
            "bitget_uta" => Some(Self::Unified),
            _ => None,
        }
    }
    pub fn kind(self) -> &'static str {
        match self {
            Self::Classic => "bitget",
            Self::Unified => "bitget_uta",
        }
    }
    pub fn ws_url(self) -> &'static str {
        match self {
            Self::Classic => BITGET_WS_CLASSIC,
            Self::Unified => BITGET_WS_UTA,
        }
    }
}

// ------------------------------------------------------------------------------------------- signing

/// The string Bitget signs: `timestamp + METHOD + requestPath [+ "?" + queryString] + body`.
pub fn bitget_prehash(ts: &str, method: &str, path: &str, qs: &str, body: &str) -> String {
    let method = method.to_ascii_uppercase();
    if qs.is_empty() {
        format!("{ts}{method}{path}{body}")
    } else {
        format!("{ts}{method}{path}?{qs}{body}")
    }
}

/// The string signed for the WebSocket login.
pub fn bitget_ws_prehash(ts: &str) -> String {
    format!("{ts}GET/user/verify")
}

/// Base64 of HMAC-SHA256 (for tools and tests; inside SealPilot the vault signs).
pub fn bitget_sign(secret: &str, prehash: &str) -> String {
    use hmac::{Hmac, KeyInit, Mac};
    let mut m = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).expect("hmac key");
    m.update(prehash.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(m.finalize().into_bytes())
}

/// Query string with the keys in ascending order, as Bitget's examples sign it.
fn sorted_query(q: &[(&str, String)]) -> String {
    let mut q = q.to_vec();
    q.sort_by(|a, b| a.0.cmp(b.0));
    encode_query(&q)
}

// ------------------------------------------------------------------------------------------- key check

/// Read-only permissions of a classic key (`/api/v2/spot/account/info` → `authorities`).
const CLASSIC_READ: &[&str] = &[
    "coor", "cpor", "stor", "smor", "ttor", "wtor", "taxr", "chor", "p2pr", "pllr",
];

fn ips_set(info: &Value) -> Option<bool> {
    match info.get("ips") {
        Some(Value::String(s)) => Some(!s.trim().is_empty()),
        Some(Value::Array(a)) => Some(!a.is_empty()),
        _ => None,
    }
}

/// A classic account's key: every permission must be one of the read-only ones, and futures must be readable.
pub fn bitget_classic_key_check(info: &Value) -> KeyCheck {
    let auth: Vec<String> = info
        .get("authorities")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let mut problems = Vec::new();
    let writable: Vec<&str> = auth
        .iter()
        .map(String::as_str)
        .filter(|a| !CLASSIC_READ.contains(a))
        .collect();
    if !writable.is_empty() {
        problems.push(KeyProblem::with(
            "bitget",
            ProblemCode::ExtraPermissions,
            writable.join(", "),
        ));
    }
    if !auth.iter().any(|a| a == "cpor" || a == "coor") {
        problems.push(KeyProblem::new("bitget", ProblemCode::CannotReadFutures));
    }
    KeyCheck {
        read_only: problems.is_empty(),
        problems,
        account_kind: BitgetAccount::Classic.kind().into(),
        ip_restricted: ips_set(info),
    }
}

/// A unified account's key (`/api/v3/account/info`): the permission type must be read-only, and no withdrawal.
pub fn bitget_uta_key_check(info: &Value) -> KeyCheck {
    let perm_type = text(info, "permType");
    let perms: Vec<String> = info
        .get("permissions")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut problems = Vec::new();
    if perm_type != "read-only" {
        problems.push(if perm_type.is_empty() {
            KeyProblem::new("bitget", ProblemCode::NotReadOnly)
        } else {
            KeyProblem::with("bitget", ProblemCode::NotReadOnly, perm_type.as_str())
        });
    }
    if perms.iter().any(|p| p == "withdraw") {
        problems.push(KeyProblem::new("bitget", ProblemCode::CanWithdraw));
    }
    KeyCheck {
        read_only: problems.is_empty(),
        problems,
        account_kind: BitgetAccount::Unified.kind().into(),
        ip_restricted: ips_set(info),
    }
}

// ------------------------------------------------------------------------------------------- mapping

fn upper(s: String) -> String {
    s.to_ascii_uppercase()
}

fn opt(x: f64) -> Option<f64> {
    (x.is_finite() && x > 0.0).then_some(x)
}

fn dir_of(s: &str) -> Option<Dir> {
    match s {
        "long" => Some(Dir::Long),
        "short" => Some(Dir::Short),
        _ => None,
    }
}

fn side_of(s: &str) -> Side {
    if s.eq_ignore_ascii_case("buy") {
        Side::Buy
    } else {
        Side::Sell
    }
}

fn flip(s: Side) -> Side {
    match s {
        Side::Buy => Side::Sell,
        Side::Sell => Side::Buy,
    }
}

/// The real direction of a classic fill or order and the position side it belongs to.
///
/// In hedge mode Bitget's `side` names the position (`buy` = long) and `tradeSide` says whether it opens or
/// closes; liquidations and deliveries name the side in `tradeSide` (`burst_close_long`). One-way mode uses
/// `side` as the trade direction (`buy_single`, `reduce_sell_single`, ...).
pub fn bitget_classic_sides(side: &str, trade_side: &str, pos_mode: &str) -> (Side, PosSide) {
    let s = side_of(side);
    let ts = trade_side.to_ascii_lowercase();
    if ts.ends_with("_long") {
        return (Side::Sell, PosSide::Long);
    }
    if ts.ends_with("_short") {
        return (Side::Buy, PosSide::Short);
    }
    if ts.contains("single") || pos_mode == "one_way_mode" {
        if ts.contains("buy") {
            return (Side::Buy, PosSide::Both);
        }
        if ts.contains("sell") {
            return (Side::Sell, PosSide::Both);
        }
        return (s, PosSide::Both);
    }
    let pos = if s == Side::Buy {
        PosSide::Long
    } else {
        PosSide::Short
    };
    match ts.as_str() {
        "open" => (s, pos),
        "close" => (flip(s), pos),
        _ => (s, PosSide::Both),
    }
}

fn liquidation_trade_side(ts: &str) -> bool {
    let t = ts.to_ascii_lowercase();
    t.contains("burst") || t.contains("adl")
}

fn fee_sum(r: &Value, key: &str) -> f64 {
    r.get("feeDetail")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|f| num(f, key)).sum())
        .unwrap_or(0.0)
}

/// A classic fill (`/api/v2/mix/order/fill-history`). Fees are reported negative for a cost.
pub fn bitget_classic_fill(r: &Value) -> Fill {
    let (side, pos_side) =
        bitget_classic_sides(&text(r, "side"), &text(r, "tradeSide"), &text(r, "posMode"));
    Fill {
        inst: upper(text(r, "symbol")),
        ts: int(r, "cTime"),
        side,
        pos_side,
        px: num(r, "price"),
        qty: num(r, "baseVolume").abs(),
        fee: fee_sum(r, "totalFee"),
        realized: num(r, "profit"),
        maker: text(r, "tradeScope") == "maker",
        trade_id: text(r, "tradeId"),
        order_id: text(r, "orderId"),
    }
}

/// A unified-account fill (`/api/v3/trade/fills`). Its fee is the amount charged (positive for a cost).
pub fn bitget_uta_fill(r: &Value) -> Fill {
    let side = side_of(&text(r, "side"));
    let pos_side = match (text(r, "tradeSide").as_str(), side) {
        ("open", Side::Buy) | ("close", Side::Sell) => PosSide::Long,
        ("open", Side::Sell) | ("close", Side::Buy) => PosSide::Short,
        _ => PosSide::Both,
    };
    Fill {
        inst: upper(text(r, "symbol")),
        ts: int(r, "createdTime"),
        side,
        pos_side,
        px: num(r, "execPrice"),
        qty: num(r, "execQty").abs(),
        fee: -fee_sum(r, "fee"),
        realized: num(r, "execPnl"),
        maker: text(r, "tradeScope") == "maker",
        trade_id: text(r, "execId"),
        order_id: text(r, "orderId"),
    }
}

/// Funding and liquidation fees of a unified account (`/api/v3/account/financial-records`), with their ids.
pub fn bitget_uta_income(r: &Value) -> Option<(Income, String)> {
    let t = text(r, "type");
    let kind = if t.contains("SETTLE_FEE_USER") && !t.starts_with("RWA_") {
        IncomeKind::Funding
    } else if t == "LIQ_FEE" {
        IncomeKind::LiquidationFee
    } else {
        return None;
    };
    Some((
        Income {
            ts: int(r, "ts"),
            kind,
            inst: upper(text(r, "symbol")),
            amount: num(r, "amount"),
        },
        format!("bitget-{}", text(r, "id")),
    ))
}

/// A closed position of a classic account (`/api/v2/mix/position/history-position`) or of a unified account
/// (`/api/v3/position/history-position`).
pub fn bitget_trip(r: &Value) -> Trip {
    let inst = upper(text(r, "symbol"));
    let side = {
        let h = text(r, "holdSide");
        if h.is_empty() {
            text(r, "posSide")
        } else {
            h
        }
    };
    let dir = if side == "short" {
        Dir::Short
    } else {
        Dir::Long
    };
    let first = |a: &str, b: &str| {
        let x = num(r, a);
        if x != 0.0 {
            x
        } else {
            num(r, b)
        }
    };
    let entry = first("openAvgPrice", "openPriceAvg");
    let exit = first("closeAvgPrice", "closePriceAvg");
    let gross = first("pnl", "cumRealisedPnl");
    // Fees are costs; their sign differs between the examples, so take the size.
    let fee = -(first("openFee", "openFeeTotal").abs() + first("closeFee", "closeFeeTotal").abs());
    let funding = num(r, "totalFunding");
    let net = match r.get("netProfit") {
        Some(Value::String(s)) if !s.is_empty() => num(r, "netProfit"),
        Some(Value::Number(_)) => num(r, "netProfit"),
        _ => gross + fee + funding,
    };
    let max_qty = num(r, "openTotalPos").abs();
    let opened = {
        let x = int(r, "ctime");
        if x > 0 {
            x
        } else {
            int(r, "createdTime")
        }
    };
    let closed = {
        let x = int(r, "utime");
        if x > 0 {
            x
        } else {
            int(r, "updatedTime")
        }
    };
    Trip {
        key: format!("bitget:{}", text(r, "positionId")),
        base: base_of(&inst),
        inst,
        dir,
        opened_ms: if opened > 0 { opened } else { closed },
        closed_ms: closed,
        entry_px: entry,
        exit_px: exit,
        max_qty,
        notional: max_qty * entry,
        gross,
        fee,
        funding,
        net,
        liquidated: false,
        carried: false,
        leverage: None,
        facts: None,
    }
}

/// Marks trips closed by a liquidation or auto-deleveraging fill.
pub fn bitget_mark_liquidations(trips: &mut [Trip], fills: &[Value]) {
    for f in fills {
        if !liquidation_trade_side(&text(f, "tradeSide")) {
            continue;
        }
        let inst = upper(text(f, "symbol"));
        let ts = int(f, "cTime");
        let (_, pos) =
            bitget_classic_sides(&text(f, "side"), &text(f, "tradeSide"), &text(f, "posMode"));
        for t in trips.iter_mut() {
            let side_ok = match pos {
                PosSide::Long => t.dir == Dir::Long,
                PosSide::Short => t.dir == Dir::Short,
                PosSide::Both => true,
            };
            if t.inst == inst && side_ok && ts >= t.opened_ms && ts <= t.closed_ms + 60_000 {
                t.liquidated = true;
            }
        }
    }
}

/// Open positions (classic `all-position` or unified `current-position`).
pub fn bitget_positions(list: &[Value], account: i64) -> Vec<Position> {
    list.iter()
        .filter_map(|p| {
            let qty = num(p, "total").abs();
            if qty == 0.0 {
                return None;
            }
            let inst = upper(text(p, "symbol"));
            let side = {
                let h = text(p, "holdSide");
                if h.is_empty() {
                    text(p, "posSide")
                } else {
                    h
                }
            };
            let dir = dir_of(&side).unwrap_or(Dir::Long);
            let entry = {
                let x = num(p, "openPriceAvg");
                if x != 0.0 {
                    x
                } else {
                    num(p, "avgPrice")
                }
            };
            let mark = num(p, "markPrice");
            let upl = match p.get("unrealizedPL") {
                Some(_) => num(p, "unrealizedPL"),
                None => num(p, "unrealisedPnl"),
            };
            let opened = {
                let x = int(p, "cTime");
                if x > 0 {
                    x
                } else {
                    int(p, "createdTime")
                }
            };
            Some(Position {
                account,
                base: base_of(&inst),
                inst,
                dir,
                qty,
                entry,
                mark,
                upl,
                notional: qty * if mark > 0.0 { mark } else { entry },
                opened_ms: (opened > 0).then_some(opened),
                leverage: opt(num(p, "leverage")),
                liq_px: opt(num(p, "liquidationPrice")),
            })
        })
        .collect()
}

fn loss_side(dir: Dir, trigger: f64, mark: f64) -> bool {
    trigger > 0.0
        && match dir {
            Dir::Long => trigger < mark,
            Dir::Short => trigger > mark,
        }
}

fn push_stop(out: &mut Vec<Stop>, s: Stop) {
    if !out
        .iter()
        .any(|o| o.inst == s.inst && o.dir == s.dir && o.trigger == s.trigger)
    {
        out.push(s);
    }
}

/// Stops of classic positions: the position's own stop-loss and the pending stop-loss / trigger orders that
/// close it (`orders-plan-pending`, plan types `profit_loss` and `normal_plan`).
pub fn bitget_classic_stops(
    plans: &[Value],
    positions: &[Position],
    raw_positions: &[Value],
    account: i64,
) -> Vec<Stop> {
    let mut out = Vec::new();
    for (p, raw) in positions.iter().zip(
        raw_positions
            .iter()
            .filter(|r| num(r, "total").abs() != 0.0),
    ) {
        let sl = num(raw, "stopLoss");
        if loss_side(p.dir, sl, p.mark) {
            push_stop(
                &mut out,
                Stop {
                    account,
                    inst: p.inst.clone(),
                    dir: p.dir,
                    trigger: sl,
                    frac: 1.0,
                },
            );
        }
    }
    for o in plans {
        let inst = upper(text(o, "symbol"));
        let plan = text(o, "planType");
        let trade_side = text(o, "tradeSide");
        let pos_side = text(o, "posSide");
        // The position the order closes.
        let dir = match dir_of(&pos_side) {
            Some(d) => {
                let closes = trade_side == "close" || plan != "normal_plan";
                if !closes {
                    continue;
                }
                d
            }
            // One-way: a sell closes a long, a buy closes a short.
            None => {
                if side_of(&text(o, "side")) == Side::Sell {
                    Dir::Long
                } else {
                    Dir::Short
                }
            }
        };
        let Some(p) = positions.iter().find(|p| p.inst == inst && p.dir == dir) else {
            continue;
        };
        let trig = match num(o, "triggerPrice") {
            t if t > 0.0 => t,
            _ => num(o, "stopLossTriggerPrice"),
        };
        if !loss_side(dir, trig, p.mark) {
            continue;
        }
        let size = num(o, "size").abs();
        let frac = if size > 0.0 && p.qty > 0.0 {
            (size / p.qty).min(1.0)
        } else {
            1.0
        };
        push_stop(
            &mut out,
            Stop {
                account,
                inst,
                dir,
                trigger: trig,
                frac,
            },
        );
    }
    out
}

/// Stops of unified-account positions: the stop-loss leg of pending take-profit / stop-loss orders.
pub fn bitget_uta_stops(orders: &[Value], positions: &[Position], account: i64) -> Vec<Stop> {
    let mut out = Vec::new();
    for o in orders {
        let inst = upper(text(o, "symbol"));
        let dir = match dir_of(&text(o, "posSide")) {
            Some(d) => d,
            None if side_of(&text(o, "side")) == Side::Sell => Dir::Long,
            None => Dir::Short,
        };
        let Some(p) = positions.iter().find(|p| p.inst == inst && p.dir == dir) else {
            continue;
        };
        let trig = num(o, "stopLoss");
        if !loss_side(dir, trig, p.mark) {
            continue;
        }
        let qty = num(o, "qty").abs();
        let frac = if qty > 0.0 && p.qty > 0.0 {
            (qty / p.qty).min(1.0)
        } else {
            1.0
        };
        push_stop(
            &mut out,
            Stop {
                account,
                inst,
                dir,
                trigger: trig,
                frac,
            },
        );
    }
    out
}

/// Open orders of a classic account (`orders-pending` → `entrustedList`).
pub fn bitget_classic_orders(list: &[Value], account: i64) -> Vec<Order> {
    list.iter()
        .map(|o| {
            let (side, pos) =
                bitget_classic_sides(&text(o, "side"), &text(o, "tradeSide"), &text(o, "posMode"));
            let left = (num(o, "size") - num(o, "baseVolume")).abs();
            Order {
                account,
                inst: upper(text(o, "symbol")),
                side: if side == Side::Buy { "buy" } else { "sell" }.into(),
                dir: match pos {
                    PosSide::Long => Some(Dir::Long),
                    PosSide::Short => Some(Dir::Short),
                    PosSide::Both => None,
                },
                px: num(o, "price"),
                qty: if left > 0.0 {
                    left
                } else {
                    num(o, "size").abs()
                },
                kind: text(o, "orderType"),
                reduce_only: text(o, "reduceOnly").eq_ignore_ascii_case("yes")
                    || text(o, "tradeSide") == "close",
                id: text(o, "orderId"),
            }
        })
        .collect()
}

/// Open orders of a unified account (`unfilled-orders` → `list`).
pub fn bitget_uta_orders(list: &[Value], account: i64) -> Vec<Order> {
    list.iter()
        .filter(|o| {
            let c = text(o, "category");
            c.is_empty() || c.eq_ignore_ascii_case(USDT_FUTURES)
        })
        .map(|o| {
            let left = (num(o, "qty") - num(o, "cumExecQty")).abs();
            Order {
                account,
                inst: upper(text(o, "symbol")),
                side: text(o, "side").to_ascii_lowercase(),
                dir: dir_of(&text(o, "posSide")),
                px: num(o, "price"),
                qty: if left > 0.0 {
                    left
                } else {
                    num(o, "qty").abs()
                },
                kind: text(o, "orderType"),
                reduce_only: text(o, "reduceOnly").eq_ignore_ascii_case("yes"),
                id: text(o, "orderId"),
            }
        })
        .collect()
}

/// The newest closed position of `dir` since `since_ms`, and whether a liquidation fill closed it.
pub fn bitget_close_of(
    rows: &[Value],
    fills: &[Value],
    dir: Dir,
    since_ms: i64,
) -> Option<CloseResult> {
    let mut trips: Vec<Trip> = rows
        .iter()
        .map(bitget_trip)
        .filter(|t| t.dir == dir && t.closed_ms >= since_ms)
        .collect();
    bitget_mark_liquidations(&mut trips, fills);
    trips
        .into_iter()
        .max_by_key(|t| t.closed_ms)
        .map(|t| CloseResult {
            pnl: t.net,
            liquidated: t.liquidated,
        })
}

/// Trade results, fees and funding in classic account bills.
pub fn bitget_bill_counts(r: &Value) -> bool {
    let t = text(r, "businessType");
    t == "contract_settle_fee"
        || t == "buy"
        || t == "sell"
        || ["open_", "close_", "force_", "burst_", "delivery_", "adl_"]
            .iter()
            .any(|p| t.starts_with(p))
}

fn arr(v: &Value, key: &str) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        _ => v
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    }
}

// ------------------------------------------------------------------------------------------- requests

impl Client {
    /// A signed GET; returns `data`.
    pub async fn bitget_get(
        &self,
        c: &dyn Keys,
        path: &str,
        q: &[(&str, String)],
    ) -> Result<Value, ExchangeError> {
        let qs = sorted_query(q);
        let ts = chrono::Utc::now().timestamp_millis().to_string();
        let mac = c
            .hmac_sha256(bitget_prehash(&ts, "GET", path, &qs, "").as_bytes())
            .await?;
        let sign = base64::engine::general_purpose::STANDARD.encode(mac);
        let url = if qs.is_empty() {
            format!("{}{path}", self.bitget_base)
        } else {
            format!("{}{path}?{qs}", self.bitget_base)
        };
        let mut req = HttpRequest::get(url)
            .header("ACCESS-KEY", c.key())
            .header("ACCESS-SIGN", sign)
            .header("ACCESS-TIMESTAMP", ts)
            .header("locale", "en-US");
        req.passphrase_header = Some("ACCESS-PASSPHRASE");
        let r = self.transport.send(req, Some(c)).await?;
        if r.status == 451 {
            return Err(ExchangeError::Restricted);
        }
        let v: Value = serde_json::from_slice(&r.body)
            .map_err(|_| ExchangeError::Refused(format!("Bitget HTTP {}", r.status)))?;
        let code = text(&v, "code");
        if code != "00000" {
            return Err(ExchangeError::Refused(format!(
                "Bitget {} {}",
                if code.is_empty() {
                    format!("HTTP {}", r.status)
                } else {
                    code
                },
                text(&v, "msg")
            )));
        }
        Ok(v.get("data").cloned().unwrap_or(Value::Null))
    }

    /// Finds the account type and checks the key's permissions.
    pub async fn bitget_check(&self, c: &dyn Keys) -> Result<KeyCheck, ExchangeError> {
        // Unified accounts answer the v3 settings with their mode; classic accounts are refused there.
        let unified = match self.bitget_get(c, "/api/v3/account/settings", &[]).await {
            // "unified" and "hybrid" are unified-account modes; "upgrading" is on its way there.
            Ok(s) => matches!(
                text(&s, "accountMode").as_str(),
                "unified" | "hybrid" | "upgrading"
            ),
            Err(ExchangeError::Network(m)) => return Err(ExchangeError::Network(m)),
            Err(_) => false,
        };
        if unified {
            let info = self.bitget_get(c, "/api/v3/account/info", &[]).await?;
            Ok(bitget_uta_key_check(&info))
        } else {
            let info = self.bitget_get(c, "/api/v2/spot/account/info", &[]).await?;
            Ok(bitget_classic_key_check(&info))
        }
    }

    /// Every page of an `idLessThan`-paged classic list between two times, in windows of `span_ms`.
    #[allow(clippy::too_many_arguments)]
    async fn bitget_paged(
        &self,
        c: &dyn Keys,
        path: &str,
        list_key: &str,
        base_q: &[(&str, String)],
        from_ms: i64,
        to_ms: i64,
        span_ms: i64,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut out = Vec::new();
        let mut end = to_ms;
        while end > from_ms {
            let start = (end - span_ms).max(from_ms);
            let mut cursor: Option<String> = None;
            for _ in 0..100 {
                let mut q = base_q.to_vec();
                q.push(("startTime", start.to_string()));
                q.push(("endTime", end.to_string()));
                q.push(("limit", "100".into()));
                if let Some(c) = &cursor {
                    q.push(("idLessThan", c.clone()));
                }
                let d = self.bitget_get(c, path, &q).await?;
                let rows = arr(&d, list_key);
                let n = rows.len();
                out.extend(rows);
                let next = text(&d, "endId");
                if n < 100 || next.is_empty() || cursor.as_deref() == Some(next.as_str()) {
                    break;
                }
                cursor = Some(next);
                pause(120).await;
            }
            end = start;
        }
        Ok(out)
    }

    /// Every page of a `cursor`-paged unified list between two times, in 30-day windows.
    async fn bitget_uta_paged(
        &self,
        c: &dyn Keys,
        path: &str,
        base_q: &[(&str, String)],
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut out = Vec::new();
        let mut end = to_ms;
        while end > from_ms {
            let start = (end - 30 * DAY).max(from_ms);
            let mut cursor: Option<String> = None;
            for _ in 0..100 {
                let mut q = base_q.to_vec();
                q.push(("startTime", start.to_string()));
                q.push(("endTime", end.to_string()));
                q.push(("limit", "100".into()));
                if let Some(c) = &cursor {
                    q.push(("cursor", c.clone()));
                }
                let d = self.bitget_get(c, path, &q).await?;
                let rows = arr(&d, "list");
                let n = rows.len();
                out.extend(rows);
                let next = text(&d, "cursor");
                if n < 100 || next.is_empty() || cursor.as_deref() == Some(next.as_str()) {
                    break;
                }
                cursor = Some(next);
                pause(120).await;
            }
            end = start;
        }
        Ok(out)
    }

    pub async fn bitget_view(
        &self,
        c: &dyn Keys,
        a: BitgetAccount,
        account: i64,
    ) -> Result<AccountView, ExchangeError> {
        match a {
            BitgetAccount::Classic => {
                let pt = [("productType", USDT_FUTURES.to_string())];
                let q_pl = [
                    ("planType", "profit_loss".to_string()),
                    ("productType", USDT_FUTURES.to_string()),
                ];
                let q_norm = [
                    ("planType", "normal_plan".to_string()),
                    ("productType", USDT_FUTURES.to_string()),
                ];
                let (raw_val, pl_val, norm_val, open_val) = tokio::try_join!(
                    self.bitget_get(c, "/api/v2/mix/position/all-position", &pt),
                    self.bitget_get(c, "/api/v2/mix/order/orders-plan-pending", &q_pl),
                    self.bitget_get(c, "/api/v2/mix/order/orders-plan-pending", &q_norm),
                    self.bitget_get(c, "/api/v2/mix/order/orders-pending", &pt),
                )?;
                let raw = arr(&raw_val, "list");
                let positions = bitget_positions(&raw, account);
                let mut plans = arr(&pl_val, "entrustedList");
                plans.extend(arr(&norm_val, "entrustedList"));
                let open = arr(&open_val, "entrustedList");
                Ok(AccountView {
                    stops: bitget_classic_stops(&plans, &positions, &raw, account),
                    orders: bitget_classic_orders(&open, account),
                    positions,
                })
            }
            BitgetAccount::Unified => {
                let cat = [("category", USDT_FUTURES.to_string())];
                let tpsl = [
                    ("category", USDT_FUTURES.to_string()),
                    ("type", "tpsl".to_string()),
                ];
                let (raw_val, strat_val, open_val) = tokio::try_join!(
                    self.bitget_get(c, "/api/v3/position/current-position", &cat),
                    self.bitget_get(c, "/api/v3/trade/unfilled-strategy-orders", &tpsl),
                    self.bitget_get(c, "/api/v3/trade/unfilled-orders", &cat),
                )?;
                let raw = arr(&raw_val, "list");
                let positions = bitget_positions(&raw, account);
                let strategy = arr(&strat_val, "list");
                let open = arr(&open_val, "list");
                Ok(AccountView {
                    stops: bitget_uta_stops(&strategy, &positions, account),
                    orders: bitget_uta_orders(&open, account),
                    positions,
                })
            }
        }
    }

    /// Account equity in USDT (classic futures account) or USD (unified account).
    pub async fn bitget_equity(
        &self,
        c: &dyn Keys,
        a: BitgetAccount,
    ) -> Result<f64, ExchangeError> {
        match a {
            BitgetAccount::Classic => {
                let d = self
                    .bitget_get(
                        c,
                        "/api/v2/mix/account/accounts",
                        &[("productType", USDT_FUTURES.to_string())],
                    )
                    .await?;
                let rows = arr(&d, "list");
                if rows.is_empty() {
                    return Err(ExchangeError::Missing("Bitget futures account"));
                }
                Ok(rows
                    .iter()
                    .map(|r| match num(r, "usdtEquity") {
                        x if x != 0.0 => x,
                        _ => num(r, "accountEquity"),
                    })
                    .sum())
            }
            BitgetAccount::Unified => {
                let d = self.bitget_get(c, "/api/v3/account/assets", &[]).await?;
                d.get("accountEquity")
                    .map(|_| num(&d, "accountEquity"))
                    .ok_or(ExchangeError::Missing("accountEquity"))
            }
        }
    }

    /// Classic fills between two times (weekly windows, as the API allows).
    pub async fn bitget_classic_fills(
        &self,
        c: &dyn Keys,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<Value>, ExchangeError> {
        self.bitget_paged(
            c,
            "/api/v2/mix/order/fill-history",
            "fillList",
            &[("productType", USDT_FUTURES.to_string())],
            from_ms,
            to_ms,
            WEEK,
        )
        .await
    }

    /// Classic closed positions between two times.
    pub async fn bitget_classic_positions_history(
        &self,
        c: &dyn Keys,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<Value>, ExchangeError> {
        self.bitget_paged(
            c,
            "/api/v2/mix/position/history-position",
            "list",
            &[("productType", USDT_FUTURES.to_string())],
            from_ms,
            to_ms,
            BITGET_HISTORY_DAYS * DAY,
        )
        .await
    }

    /// Unified-account fills between two times.
    pub async fn bitget_uta_fills(
        &self,
        c: &dyn Keys,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<Value>, ExchangeError> {
        let rows = self
            .bitget_uta_paged(
                c,
                "/api/v3/trade/fills",
                &[("category", USDT_FUTURES.to_string())],
                from_ms,
                to_ms,
            )
            .await?;
        Ok(rows
            .into_iter()
            .filter(|r| {
                let c = text(r, "category");
                c.is_empty() || c.eq_ignore_ascii_case(USDT_FUTURES)
            })
            .collect())
    }

    /// Unified-account financial records (funding, liquidation fees, ...) between two times.
    pub async fn bitget_uta_records(
        &self,
        c: &dyn Keys,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<Value>, ExchangeError> {
        self.bitget_uta_paged(
            c,
            "/api/v3/account/financial-records",
            &[("category", USDT_FUTURES.to_string())],
            from_ms,
            to_ms,
        )
        .await
    }

    /// Trade results, fees and funding since `start_ms`, USDT.
    pub async fn bitget_realized_since(
        &self,
        c: &dyn Keys,
        a: BitgetAccount,
        start_ms: i64,
        now_ms: i64,
    ) -> Result<f64, ExchangeError> {
        match a {
            BitgetAccount::Classic => {
                let bills = self
                    .bitget_paged(
                        c,
                        "/api/v2/mix/account/bill",
                        "bills",
                        &[("productType", USDT_FUTURES.to_string())],
                        start_ms,
                        now_ms,
                        30 * DAY,
                    )
                    .await?;
                Ok(bills
                    .iter()
                    .filter(|b| bitget_bill_counts(b))
                    .map(|b| num(b, "amount") + num(b, "fee"))
                    .sum())
            }
            BitgetAccount::Unified => {
                let fills = self.bitget_uta_fills(c, start_ms, now_ms).await?;
                let records = self.bitget_uta_records(c, start_ms, now_ms).await?;
                let trades: f64 = fills
                    .iter()
                    .map(bitget_uta_fill)
                    .map(|f| f.realized + f.fee)
                    .sum();
                let income: f64 = records
                    .iter()
                    .filter_map(bitget_uta_income)
                    .map(|(i, _)| i.amount)
                    .sum();
                Ok(trades + income)
            }
        }
    }

    pub async fn bitget_close_result(
        &self,
        c: &dyn Keys,
        a: BitgetAccount,
        inst: &str,
        dir: Dir,
        opened_ms: i64,
        now_ms: i64,
    ) -> Result<Option<CloseResult>, ExchangeError> {
        let since = opened_ms - 60_000;
        let end = now_ms.max(since + 1);
        match a {
            BitgetAccount::Classic => {
                let q = [
                    ("productType", USDT_FUTURES.to_string()),
                    ("symbol", inst.to_string()),
                ];
                let rows = self
                    .bitget_paged(
                        c,
                        "/api/v2/mix/position/history-position",
                        "list",
                        &q,
                        since,
                        end,
                        BITGET_HISTORY_DAYS * DAY,
                    )
                    .await?;
                let fills = self
                    .bitget_paged(
                        c,
                        "/api/v2/mix/order/fill-history",
                        "fillList",
                        &q,
                        (end - WEEK).max(since),
                        end,
                        WEEK,
                    )
                    .await
                    .unwrap_or_default();
                Ok(bitget_close_of(&rows, &fills, dir, since))
            }
            BitgetAccount::Unified => {
                // Closing fills of the position: their realized result, fees included.
                let fills: Vec<Fill> = self
                    .bitget_uta_fills(c, since, end)
                    .await?
                    .iter()
                    .map(bitget_uta_fill)
                    .filter(|f| {
                        f.inst == inst
                            && f.realized != 0.0
                            && match dir {
                                Dir::Long => f.side == Side::Sell,
                                Dir::Short => f.side == Side::Buy,
                            }
                    })
                    .collect();
                if fills.is_empty() {
                    return Ok(None);
                }
                Ok(Some(CloseResult {
                    pnl: fills.iter().map(|f| f.realized + f.fee).sum(),
                    liquidated: false,
                }))
            }
        }
    }
}

// ------------------------------------------------------------------------------------------- stream

fn order_status(s: &str) -> &'static str {
    match s {
        "live" | "new" => "new",
        "partially_filled" | "partial-fill" => "partial",
        "filled" | "full-fill" => "filled",
        "canceled" | "cancelled" => "canceled",
        _ => "other",
    }
}

/// A classic `orders` push.
pub fn bitget_classic_order_event(o: &Value) -> OrderEvent {
    let trade_side = text(o, "tradeSide");
    let (side, _) = bitget_classic_sides(&text(o, "side"), &trade_side, &text(o, "posMode"));
    let pnl = match num(o, "pnl") {
        x if x != 0.0 => x,
        _ => num(o, "totalProfits"),
    };
    OrderEvent {
        ts: int(o, "uTime").max(int(o, "cTime")),
        inst: upper(text(o, "instId")),
        side: if side == Side::Buy { "buy" } else { "sell" }.into(),
        status: order_status(&text(o, "status")).into(),
        kind: text(o, "orderType"),
        px: num(o, "price"),
        qty: num(o, "size"),
        filled: num(o, "accBaseVolume"),
        avg: num(o, "priceAvg"),
        reduce_only: text(o, "reduceOnly").eq_ignore_ascii_case("yes") || trade_side == "close",
        pnl,
        liquidation: liquidation_trade_side(&trade_side)
            || text(o, "orderSource").contains("liquidation"),
        id: text(o, "orderId"),
    }
}

/// A unified-account `order` push.
pub fn bitget_uta_order_event(o: &Value) -> OrderEvent {
    let delegate = text(o, "delegateType").to_ascii_lowercase();
    OrderEvent {
        ts: int(o, "updatedTime").max(int(o, "createdTime")),
        inst: upper(text(o, "symbol")),
        side: text(o, "side").to_ascii_lowercase(),
        status: order_status(&text(o, "orderStatus")).into(),
        kind: text(o, "orderType"),
        px: num(o, "price"),
        qty: num(o, "qty"),
        filled: num(o, "cumExecQty"),
        avg: num(o, "avgPrice"),
        reduce_only: text(o, "reduceOnly").eq_ignore_ascii_case("yes"),
        pnl: num(o, "totalProfit"),
        liquidation: delegate.contains("liquidat") || delegate.contains("burst"),
        id: text(o, "orderId"),
    }
}

/// Events from one push of either private stream.
pub fn bitget_events(m: &Value) -> Vec<Event> {
    let arg = m.get("arg").cloned().unwrap_or(Value::Null);
    let channel = {
        let c = text(&arg, "channel");
        if c.is_empty() {
            text(&arg, "topic")
        } else {
            c
        }
    };
    let data = match m.get("data") {
        Some(Value::Array(d)) => d.as_slice(),
        _ => return Vec::new(),
    };
    match channel.as_str() {
        "orders" => {
            let it = text(&arg, "instType");
            if !(it.is_empty() || it.eq_ignore_ascii_case(USDT_FUTURES)) {
                return Vec::new();
            }
            data.iter()
                .map(|o| Event::Order(bitget_classic_order_event(o)))
                .collect()
        }
        "order" => data
            .iter()
            .filter(|o| text(o, "category").eq_ignore_ascii_case(USDT_FUTURES))
            .map(|o| Event::Order(bitget_uta_order_event(o)))
            .collect(),
        "orders-algo" | "strategy-order" => vec![Event::AlgoChanged],
        "positions" => {
            let mut out = Vec::new();
            for p in data {
                let inst = text(p, "instId");
                if inst.is_empty() {
                    continue;
                }
                let one_way = text(p, "posMode") != "hedge_mode";
                let dir = match text(p, "holdSide").to_ascii_lowercase().as_str() {
                    "long" => Some(Dir::Long),
                    "short" => Some(Dir::Short),
                    _ => None,
                };
                let opened = int(p, "cTime");
                out.push(Event::Position(PositionEvent {
                    inst,
                    dir,
                    one_way,
                    qty: num(p, "total").abs(),
                    entry: num(p, "openPriceAvg"),
                    mark: num(p, "markPrice"),
                    upl: num(p, "unrealizedPL"),
                    notional: 0.0,
                    opened_ms: (opened > 0).then_some(opened),
                }));
            }
            if out.is_empty() {
                vec![Event::AccountChanged]
            } else {
                out
            }
        }
        "position" => {
            let mut out = Vec::new();
            for p in data {
                let inst = text(p, "symbol");
                if inst.is_empty() {
                    continue;
                }
                let one_way = text(p, "holdMode") != "hedge_mode";
                let dir = match text(p, "posSide").to_ascii_lowercase().as_str() {
                    "long" => Some(Dir::Long),
                    "short" => Some(Dir::Short),
                    _ => None,
                };
                let qty = if text(p, "positionStatus") == "ended" {
                    0.0
                } else {
                    num(p, "size").abs()
                };
                let opened = int(p, "createdTime");
                out.push(Event::Position(PositionEvent {
                    inst,
                    dir,
                    one_way,
                    qty,
                    entry: num(p, "avgPrice"),
                    mark: num(p, "markPrice"),
                    upl: num(p, "unrealisedPnl"),
                    notional: 0.0,
                    opened_ms: (opened > 0).then_some(opened),
                }));
            }
            if out.is_empty() {
                vec![Event::AccountChanged]
            } else {
                out
            }
        }
        _ => Vec::new(),
    }
}

/// One private connection. Returns when it drops; the caller reconnects.
pub async fn bitget_stream(
    client: &Client,
    a: BitgetAccount,
    c: &dyn Keys,
    tx: &mpsc::Sender<Event>,
) -> Result<(), StreamError> {
    let mut ws = timeout(Duration::from_secs(15), client.transport.ws(a.ws_url()))
        .await
        .map_err(|e| StreamError::Connect(e.to_string()))??;
    let ts = chrono::Utc::now().timestamp_millis().to_string();
    let mac = c.hmac_sha256(bitget_ws_prehash(&ts).as_bytes()).await?;
    let login = json!({"op": "login", "args": [{
        "apiKey": c.key(), "passphrase": PASSPHRASE, "timestamp": ts,
        "sign": base64::engine::general_purpose::STANDARD.encode(mac),
    }]});
    ws.send_login(login.to_string(), c).await?;
    let mut ok = false;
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
        match text(&v, "event").as_str() {
            "login" if text(&v, "code") == "0" => {
                ok = true;
                break;
            }
            "login" | "error" => {
                return Err(StreamError::Refused(format!(
                    "Bitget login: {} {}",
                    text(&v, "code"),
                    text(&v, "msg")
                )))
            }
            _ => {}
        }
    }
    if !ok {
        return Err(StreamError::Refused("Bitget login: no reply".into()));
    }
    let args = match a {
        BitgetAccount::Classic => json!([
            {"instType": USDT_FUTURES, "channel": "orders", "instId": "default"},
            {"instType": USDT_FUTURES, "channel": "orders-algo", "instId": "default"},
            {"instType": USDT_FUTURES, "channel": "positions", "instId": "default"},
        ]),
        BitgetAccount::Unified => json!([
            {"instType": "UTA", "topic": "order"},
            {"instType": "UTA", "topic": "strategy-order"},
            {"instType": "UTA", "topic": "position"},
        ]),
    };
    ws.send(json!({"op": "subscribe", "args": args}).to_string())
        .await?;
    loop {
        // Bitget wants a text "ping" at least every 30 s.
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
                            "Bitget stream: {} {}",
                            text(&v, "code"),
                            text(&v, "msg")
                        )));
                    }
                    for e in bitget_events(&v) {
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
