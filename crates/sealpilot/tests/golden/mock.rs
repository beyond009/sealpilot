//! A fake of the five exchanges' REST APIs (and a notification sink), served on 127.0.0.1 for the golden
//! harness. It answers from the fixture tables with each venue's real filtering and paging (time windows,
//! cursors, offsets, `after` ids), so the exchange clients run their real request loops against it.
//!
//! This is the lowest stable boundary of the trading core: whatever moves into plugins still has to speak these
//! HTTP APIs, so the mock and the fixtures stay as they are after the refactor.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

/// One exchange account the mock knows: found by its API key (or Hyperliquid address).
#[derive(Debug, Clone, Default)]
pub struct Account {
    pub venue: String,
    pub auth: String,
    /// Single answers (key permissions, account config, Hyperliquid clearinghouse state, ...).
    pub objects: Map<String, Value>,
    /// Row lists (fills, income, positions, orders, ...).
    pub tables: BTreeMap<String, Vec<Value>>,
}

#[derive(Debug, Default)]
pub struct Mock {
    pub accounts: Vec<Account>,
    pub public: Value,
    /// Messages the app delivered to the notification channel, in order.
    pub delivered: Vec<String>,
    /// Requests the mock had no answer for (a harness bug or a new endpoint).
    pub unmatched: Vec<String>,
}

pub type Shared = Arc<Mutex<Mock>>;

/// Serve the mock; returns its base URL.
pub async fn serve(m: Shared) -> String {
    let app = axum::Router::new().fallback(handle).with_state(m);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(l, app).await.unwrap();
    });
    format!("http://{addr}")
}

fn query(uri: &Uri) -> HashMap<String, String> {
    uri.query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .into_owned()
                .collect()
        })
        .unwrap_or_default()
}

fn f(v: &Value, k: &str) -> f64 {
    match v.get(k) {
        Some(Value::String(s)) => s.parse().unwrap_or(0.0),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn i(v: &Value, k: &str) -> i64 {
    match v.get(k) {
        Some(Value::String(s)) => s
            .parse::<i64>()
            .ok()
            .or_else(|| s.parse::<f64>().ok().map(|x| x as i64))
            .unwrap_or(0),
        Some(Value::Number(n)) => n.as_i64().unwrap_or(n.as_f64().unwrap_or(0.0) as i64),
        _ => 0,
    }
}

fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn qi(q: &HashMap<String, String>, k: &str) -> Option<i64> {
    q.get(k).and_then(|x| x.parse().ok())
}

async fn handle(
    State(m): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    let q = query(&uri);
    let header = |k: &str| {
        headers
            .get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string()
    };
    let mut mock = m.lock().unwrap();
    let r = if path.starts_with("/notify/") {
        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        mock.delivered.push(s(&v, "content"));
        Some((StatusCode::NO_CONTENT, Value::Null))
    } else if path.starts_with("/api/v5/") {
        okx(&mock, &path, &q, &header("OK-ACCESS-KEY"))
    } else if path.starts_with("/sapi/") || path.starts_with("/papi/") || path.starts_with("/fapi/")
    {
        binance(&mock, &path, &q, &header("X-MBX-APIKEY"))
    } else if path.starts_with("/v5/") {
        bybit(&mock, &path, &q, &header("X-BAPI-API-KEY"))
    } else if let Some(p) = path.strip_prefix("/api/v4") {
        gate(&mock, p, &q, &header("KEY"))
    } else if path == "/info" && method == Method::POST {
        let b: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        hyperliquid(&mock, &b)
    } else {
        None
    };
    match r {
        Some((st, _)) if st == StatusCode::NO_CONTENT => st.into_response(),
        Some((st, v)) => (st, Json(v)).into_response(),
        None => {
            let body = String::from_utf8_lossy(&body).to_string();
            mock.unmatched.push(format!("{method} {path} {body}"));
            (
                StatusCode::NOT_FOUND,
                Json(json!({"msg": "golden mock: no answer"})),
            )
                .into_response()
        }
    }
}

fn account<'a>(m: &'a Mock, venue: &str, auth: &str) -> Option<&'a Account> {
    m.accounts
        .iter()
        .find(|a| a.venue == venue && a.auth.eq_ignore_ascii_case(auth))
}

fn table<'a>(a: &'a Account, name: &str) -> &'a [Value] {
    a.tables.get(name).map(Vec::as_slice).unwrap_or(&[])
}

fn obj(a: &Account, name: &str) -> Value {
    a.objects.get(name).cloned().unwrap_or(Value::Null)
}

type Answer = Option<(StatusCode, Value)>;

fn ok(v: Value) -> Answer {
    Some((StatusCode::OK, v))
}

// ---------- OKX ----------

fn okx(m: &Mock, path: &str, q: &HashMap<String, String>, key: &str) -> Answer {
    let wrap = |data: Value| ok(json!({"code": "0", "msg": "", "data": data}));
    match path {
        "/api/v5/public/instruments" => {
            let t = q.get("instType").cloned().unwrap_or_default();
            return wrap(m.public["okx_instruments"][t].clone());
        }
        "/api/v5/market/history-candles" => return okx_candles(m, q),
        _ => {}
    }
    let Some(a) = account(m, "okx", key) else {
        return ok(json!({"code": "50111", "msg": "Invalid OK-ACCESS-KEY", "data": []}));
    };
    let limit = qi(q, "limit").unwrap_or(100) as usize;
    let inst_type = |r: &Value, want: Option<&String>| want.is_none_or(|w| s(r, "instType") == *w);
    match path {
        "/api/v5/account/config" => wrap(json!([obj(a, "config")])),
        "/api/v5/account/balance" => wrap(json!(table(a, "balance"))),
        "/api/v5/account/positions" => wrap(json!(table(a, "positions"))),
        "/api/v5/trade/orders-pending" => wrap(json!(table(a, "orders_pending"))),
        "/api/v5/trade/orders-algo-pending" => {
            let kinds: Vec<String> = q
                .get("ordType")
                .map(|t| t.split(',').map(str::to_string).collect())
                .unwrap_or_default();
            wrap(json!(table(a, "algo_pending")
                .iter()
                .filter(|r| kinds.contains(&s(r, "ordType")))
                .collect::<Vec<_>>()))
        }
        "/api/v5/account/positions-history" => {
            let mut rows: Vec<&Value> = table(a, "positions_history")
                .iter()
                .filter(|r| inst_type(r, q.get("instType")))
                .filter(|r| q.get("instId").is_none_or(|x| s(r, "instId") == *x))
                .filter(|r| qi(q, "after").is_none_or(|x| i(r, "uTime") < x))
                .collect();
            rows.sort_by_key(|r| std::cmp::Reverse(i(r, "uTime")));
            rows.truncate(limit);
            wrap(json!(rows))
        }
        "/api/v5/trade/fills-history" => {
            let mut rows: Vec<&Value> = table(a, "fills_history")
                .iter()
                .filter(|r| inst_type(r, q.get("instType")))
                .filter(|r| qi(q, "after").is_none_or(|x| i(r, "billId") < x))
                .collect();
            rows.sort_by_key(|r| std::cmp::Reverse(i(r, "billId")));
            rows.truncate(limit);
            wrap(json!(rows))
        }
        "/api/v5/account/bills" => {
            let mut rows: Vec<&Value> = table(a, "bills")
                .iter()
                .filter(|r| qi(q, "begin").is_none_or(|x| i(r, "ts") >= x))
                .filter(|r| qi(q, "after").is_none_or(|x| i(r, "billId") < x))
                .collect();
            rows.sort_by_key(|r| std::cmp::Reverse(i(r, "billId")));
            rows.truncate(limit);
            wrap(json!(rows))
        }
        _ => None,
    }
}

/// Candles from a fixed price model (see `price`), newest first and older than `after`, as OKX pages them.
fn okx_candles(m: &Mock, q: &HashMap<String, String>) -> Answer {
    let c = &m.public["candles"];
    let inst = q.get("instId").cloned().unwrap_or_default();
    let base = inst.split('-').next().unwrap_or("").to_string();
    let Some(base_px) = c["base"].get(&base).and_then(Value::as_f64) else {
        return ok(json!({"code": "51001", "msg": "Instrument ID does not exist", "data": []}));
    };
    let bar = match q.get("bar").map(String::as_str) {
        Some("1m") => 60_000,
        Some("15m") => 900_000,
        _ => return ok(json!({"code": "51000", "msg": "bad bar", "data": []})),
    };
    let from = c["from"].as_i64().unwrap_or(0);
    let to = c["to"].as_i64().unwrap_or(0);
    let after = qi(q, "after").unwrap_or(to).min(to);
    let limit = qi(q, "limit").unwrap_or(100);
    let mut out = Vec::new();
    let mut t = (after - 1).div_euclid(bar) * bar;
    while t >= from && (out.len() as i64) < limit {
        let o = price(base_px, t);
        let cl = price(base_px, t + bar);
        let mid = price(base_px, t + bar / 2);
        let h = o.max(cl).max(mid) * 1.0008;
        let l = o.min(cl).min(mid) * 0.9992;
        out.push(json!([
            t.to_string(),
            sig(o),
            sig(h),
            sig(l),
            sig(cl),
            "100",
            "0",
            "0",
            "1"
        ]));
        t -= bar;
    }
    ok(json!({"code": "0", "msg": "", "data": out}))
}

/// The candle price model: two slow waves around the base price. Pure and deterministic.
pub fn price(base: f64, t: i64) -> f64 {
    let x = t as f64 / 3_600_000.0;
    base * (1.0 + 0.03 * (x / 41.0).sin() + 0.008 * (x / 3.7).sin())
}

/// A price as OKX writes it: a decimal string, here with 8 significant digits.
fn sig(x: f64) -> String {
    let r: f64 = format!("{x:.7e}").parse().unwrap();
    format!("{r}")
}

// ---------- Binance ----------

fn binance(m: &Mock, path: &str, q: &HashMap<String, String>, key: &str) -> Answer {
    let Some(a) = account(m, "binance", key) else {
        return Some((
            StatusCode::UNAUTHORIZED,
            json!({"code": -2015, "msg": "Invalid API-key, IP, or permissions for action."}),
        ));
    };
    let refused = || {
        Some((
            StatusCode::BAD_REQUEST,
            json!({"code": -2015, "msg": "Invalid API-key, IP, or permissions for action."}),
        ))
    };
    let kind = a.objects.get("kind").and_then(Value::as_str).unwrap_or("");
    let pm = kind == "binance_pm";
    // The endpoints of the other account type are refused, as Binance does.
    let um_path = path.starts_with("/fapi/");
    let pm_path = path.starts_with("/papi/");
    if (um_path && pm && path != "/fapi/v2/balance") || (pm_path && !pm) {
        return refused();
    }
    let limit = qi(q, "limit").unwrap_or(500) as usize;
    let p = path
        .trim_start_matches("/papi/v1/um/")
        .trim_start_matches("/fapi/v1/")
        .trim_start_matches("/fapi/v2/");
    match (path, p) {
        ("/sapi/v1/account/apiRestrictions", _) => ok(obj(a, "api_restrictions")),
        ("/papi/v1/account", _) => ok(json!({"uniMMR": "5.0", "accountStatus": "NORMAL"})),
        ("/fapi/v2/balance", _) if !pm => ok(json!([])),
        ("/fapi/v2/balance", _) => refused(),
        (_, "income") => {
            let (st, en) = (
                qi(q, "startTime").unwrap_or(0),
                qi(q, "endTime").unwrap_or(i64::MAX),
            );
            let mut rows: Vec<&Value> = table(a, "income")
                .iter()
                .filter(|r| (st..=en).contains(&i(r, "time")))
                .collect();
            rows.sort_by_key(|r| (i(r, "time"), i(r, "tranId")));
            rows.truncate(limit);
            ok(json!(rows))
        }
        (_, "userTrades") => {
            let sym = q.get("symbol").cloned().unwrap_or_default();
            let (st, en) = (
                qi(q, "startTime").unwrap_or(0),
                qi(q, "endTime").unwrap_or(i64::MAX),
            );
            let from_id = qi(q, "fromId");
            let mut rows: Vec<&Value> = table(a, "user_trades")
                .iter()
                .filter(|r| s(r, "symbol") == sym)
                .filter(|r| match from_id {
                    Some(id) => i(r, "id") >= id,
                    None => (st..=en).contains(&i(r, "time")),
                })
                .collect();
            rows.sort_by_key(|r| i(r, "id"));
            rows.truncate(limit);
            ok(json!(rows))
        }
        (_, "positionRisk") => ok(json!(table(a, "position_risk"))),
        (_, "openOrders") => ok(json!(table(a, "open_orders"))),
        (_, "openAlgoOrders") | (_, "algo/openAlgoOrders") => {
            if a.objects.get("algo_refused") == Some(&Value::Bool(true)) {
                return refused();
            }
            ok(json!(table(a, "algo_orders")))
        }
        _ => None,
    }
}

// ---------- Bybit ----------

/// Bybit pages with an opaque cursor; here it is the offset into the sorted rows.
fn paged(rows: Vec<&Value>, q: &HashMap<String, String>) -> Value {
    let limit = qi(q, "limit").unwrap_or(50) as usize;
    let start = qi(q, "cursor").unwrap_or(0) as usize;
    let page: Vec<&&Value> = rows.iter().skip(start).take(limit).collect();
    let next = if start + limit < rows.len() {
        (start + limit).to_string()
    } else {
        String::new()
    };
    json!({"list": page, "nextPageCursor": next})
}

fn newest<'a>(mut rows: Vec<&'a Value>, field: &str) -> Vec<&'a Value> {
    rows.sort_by_key(|r| std::cmp::Reverse((i(r, field), s(r, "id"))));
    rows
}

fn bybit(m: &Mock, path: &str, q: &HashMap<String, String>, key: &str) -> Answer {
    let wrap = |r: Value| ok(json!({"retCode": 0, "retMsg": "OK", "result": r}));
    let Some(a) = account(m, "bybit", key) else {
        return ok(json!({"retCode": 10003, "retMsg": "API key is invalid.", "result": {}}));
    };
    let window = |r: &Value, field: &str| {
        let t = i(r, field);
        qi(q, "startTime").is_none_or(|x| t >= x) && qi(q, "endTime").is_none_or(|x| t <= x)
    };
    let settle = |r: &Value| q.get("settleCoin").is_none_or(|c| s(r, "settleCoin") == *c);
    match path {
        "/v5/user/query-api" => wrap(obj(a, "query_api")),
        "/v5/account/transaction-log" => {
            let rows = table(a, "transaction_log")
                .iter()
                .filter(|r| window(r, "transactionTime"))
                .collect();
            wrap(paged(newest(rows, "transactionTime"), q))
        }
        "/v5/execution/list" => {
            let rows = table(a, "executions")
                .iter()
                .filter(|r| window(r, "execTime"))
                .collect();
            wrap(paged(newest(rows, "execTime"), q))
        }
        "/v5/position/list" => {
            let rows = table(a, "positions").iter().filter(|r| settle(r)).collect();
            wrap(paged(rows, q))
        }
        "/v5/order/realtime" => {
            let t = if q.get("orderFilter").map(String::as_str) == Some("StopOrder") {
                "stop_orders"
            } else {
                "orders"
            };
            let rows = table(a, t).iter().filter(|r| settle(r)).collect();
            wrap(paged(rows, q))
        }
        "/v5/position/closed-pnl" => {
            let rows = table(a, "closed_pnl")
                .iter()
                .filter(|r| q.get("symbol").is_none_or(|x| s(r, "symbol") == *x))
                .filter(|r| window(r, "updatedTime"))
                .collect();
            wrap(paged(newest(rows, "updatedTime"), q))
        }
        _ => None,
    }
}

// ---------- Gate ----------

fn gate(m: &Mock, path: &str, q: &HashMap<String, String>, key: &str) -> Answer {
    if path == "/futures/usdt/contracts" {
        return ok(m.public["gate_contracts"].clone());
    }
    let Some(a) = account(m, "gate", key) else {
        return Some((
            StatusCode::UNAUTHORIZED,
            json!({"label": "INVALID_KEY", "message": "Invalid key provided"}),
        ));
    };
    let limit = qi(q, "limit").unwrap_or(100) as usize;
    let offset = qi(q, "offset").unwrap_or(0) as usize;
    let page = |mut rows: Vec<&Value>, field: &str| {
        rows.sort_by(|x, y| f(y, field).total_cmp(&f(x, field)));
        ok(json!(rows
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect::<Vec<_>>()))
    };
    let window = |r: &Value, field: &str| {
        let t = f(r, field);
        qi(q, "from").is_none_or(|x| t >= x as f64) && qi(q, "to").is_none_or(|x| t <= x as f64)
    };
    match path {
        "/account/main_keys" => ok(obj(a, "main_keys")),
        "/account/detail" => ok(json!({"user_id": 10001})),
        "/futures/usdt/position_close" => page(
            table(a, "position_close")
                .iter()
                .filter(|r| window(r, "time"))
                .filter(|r| q.get("contract").is_none_or(|c| s(r, "contract") == *c))
                .collect(),
            "time",
        ),
        "/futures/usdt/my_trades_timerange" => page(
            table(a, "my_trades")
                .iter()
                .filter(|r| window(r, "create_time"))
                .collect(),
            "create_time",
        ),
        "/futures/usdt/account_book" => page(
            table(a, "account_book")
                .iter()
                .filter(|r| window(r, "time"))
                .collect(),
            "time",
        ),
        "/futures/usdt/positions" => page(table(a, "positions").iter().collect(), "none"),
        "/futures/usdt/price_orders" => page(table(a, "price_orders").iter().collect(), "none"),
        "/futures/usdt/orders" => page(table(a, "orders").iter().collect(), "none"),
        _ => None,
    }
}

// ---------- Hyperliquid ----------

fn hyperliquid(m: &Mock, b: &Value) -> Answer {
    let ty = s(b, "type");
    if ty == "perpDexs" {
        return ok(m.public["hl_perp_dexs"].clone());
    }
    let user = s(b, "user");
    let Some(a) = account(m, "hyperliquid", &user) else {
        return match ty.as_str() {
            "userRole" => ok(json!({"role": "missing"})),
            _ => ok(json!([])),
        };
    };
    let since = |field: &str, rows: &[Value]| -> Vec<Value> {
        let st = i(b, "startTime");
        let mut v: Vec<Value> = rows.iter().filter(|r| i(r, field) >= st).cloned().collect();
        v.sort_by_key(|r| (i(r, field), s(r, "tid")));
        v
    };
    match ty.as_str() {
        "userRole" => ok(obj(a, "role")),
        "clearinghouseState" if s(b, "dex").is_empty() => ok(obj(a, "clearinghouse")),
        "clearinghouseState" => Some((StatusCode::UNPROCESSABLE_ENTITY, json!("unknown dex"))),
        "userFills" => ok(json!(table(a, "fills"))),
        "userFillsByTime" => {
            let mut v = since("time", table(a, "fills"));
            v.truncate(2000);
            ok(json!(v))
        }
        "userFunding" => {
            let mut v = since("time", table(a, "funding"));
            v.truncate(500);
            ok(json!(v))
        }
        "frontendOpenOrders" => ok(json!(table(a, "open_orders"))),
        _ => None,
    }
}

/// Apply one step of the live script to an account: `set` replaces tables and objects, `append` adds rows.
pub fn apply(a: &mut Account, change: &Value) {
    if let Some(set) = change.get("set").and_then(Value::as_object) {
        for (k, v) in set {
            match v {
                Value::Array(rows) => {
                    a.tables.insert(k.clone(), rows.clone());
                }
                other => {
                    a.objects.insert(k.clone(), other.clone());
                }
            }
        }
    }
    if let Some(add) = change.get("append").and_then(Value::as_object) {
        for (k, v) in add {
            a.tables
                .entry(k.clone())
                .or_default()
                .extend(v.as_array().cloned().unwrap_or_default());
        }
    }
}
