//! The benchmark's pure parts: which candles, how they are paged and parsed, when a trade is ready, the result
//! and the trade panel's view. No I/O except through the `fetch` closure given to [`fetch_range`].

use std::future::Future;

use sealpilot_core::bench::{bar_for, control_return, real_return, seed, SPREAD_MS};
use sealpilot_core::{Dir, Trip};
use serde_json::{json, Value};

/// The live open time and the history's first fill can differ by a little.
pub const MATCH_MS: i64 = 3 * 60_000;
/// Most pages read for one trade (a week of minutes is about 100).
pub const MAX_PAGES: i64 = 200;

/// The OKX perpetual of the trade's coin: the trade's own for an OKX contract, else `COIN-USDT-SWAP`.
/// Returns are ratios, so a "1000PEPE"-style contract needs no scaling.
pub fn okx_inst(t: &Trip) -> String {
    if t.inst.ends_with("-SWAP") {
        t.inst.clone()
    } else {
        format!("{}-USDT-SWAP", t.base.to_uppercase())
    }
}

/// An instrument name safe to put in a URL.
pub fn safe_inst(inst: &str) -> bool {
    !inst.is_empty()
        && inst.len() <= 40
        && inst
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// OKX's name for the bar.
pub fn bar_name(bar_ms: i64) -> Option<&'static str> {
    match bar_ms {
        60_000 => Some("1m"),
        900_000 => Some("15m"),
        _ => None,
    }
}

/// One page of history candles older than `after`, newest first.
pub fn page_url(inst: &str, bar_ms: i64, after: i64) -> Option<String> {
    let bar = bar_name(bar_ms)?;
    safe_inst(inst).then(|| {
        format!(
            "{}/api/v5/market/history-candles?instId={inst}&bar={bar}&after={after}&limit=100",
            crate::OKX
        )
    })
}

/// The cache holds the window when at least 98% of its candles are there.
pub fn cache_covers(rows: usize, bar: i64, start: i64, end: i64) -> bool {
    let expected = ((end - start) / bar.max(1)).max(0) as usize;
    expected > 0 && rows * 100 >= expected * 98
}

#[derive(Debug, Clone, PartialEq)]
pub enum FetchError {
    /// OKX has no such instrument (code 51001): nothing to compare with.
    NoMarket,
    /// Anything else; try again later.
    Other(String),
}

fn num(v: &Value) -> f64 {
    match v {
        Value::String(s) => s.parse().unwrap_or(f64::NAN),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

/// Parses one OKX answer: its candles as `[ts, o, h, l, c, vol]`, newest first as sent.
pub fn parse_page(v: &Value) -> Result<Vec<[f64; 6]>, FetchError> {
    let code = v.get("code").and_then(Value::as_str).unwrap_or("0");
    if code == "51001" {
        return Err(FetchError::NoMarket);
    }
    if code != "0" {
        let msg = v.get("msg").and_then(Value::as_str).unwrap_or("no candles");
        return Err(FetchError::Other(format!("OKX {code}: {msg}")));
    }
    Ok(v.get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|k| {
            let k = k.as_array()?;
            (k.len() >= 6).then(|| {
                [
                    num(&k[0]),
                    num(&k[1]),
                    num(&k[2]),
                    num(&k[3]),
                    num(&k[4]),
                    num(&k[5]),
                ]
            })
        })
        .collect())
}

/// Candles of `[start, end)`, oldest first, read page by page through `fetch` (which returns OKX's JSON).
pub async fn fetch_range<F, Fut>(
    inst: &str,
    bar: i64,
    start: i64,
    end: i64,
    mut fetch: F,
) -> Result<Vec<[f64; 6]>, FetchError>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    if end <= start {
        return Ok(Vec::new());
    }
    let mut rows: Vec<[f64; 6]> = Vec::new();
    let mut after = end;
    let pages = ((end - start) / bar / 100 + 2).min(MAX_PAGES);
    for _ in 0..pages {
        let url = page_url(inst, bar, after)
            .ok_or_else(|| FetchError::Other("bad instrument or bar".into()))?;
        let data = parse_page(&fetch(url).await.map_err(FetchError::Other)?)?;
        if data.is_empty() {
            break;
        }
        let n = data.len();
        rows.extend(data);
        let oldest = rows.iter().map(|r| r[0] as i64).min().unwrap_or(start);
        if oldest <= start || n < 100 {
            break;
        }
        after = oldest;
    }
    rows.retain(|r| r[0] as i64 >= start && (r[0] as i64) < end && r.iter().all(|x| x.is_finite()));
    rows.sort_by(|a, b| a[0].total_cmp(&b[0]));
    rows.dedup_by(|a, b| a[0] == b[0]);
    Ok(rows)
}

/// A trade can be worked out once the prices for the latest random entry's hold exist.
pub fn ready(t: &Trip, now: i64) -> bool {
    now >= t.opened_ms + SPREAD_MS + (t.closed_ms - t.opened_ms) + bar_for(t)
}

/// What is stored for a trade.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub control: Option<f64>,
    pub bar_ms: i64,
    pub note: String,
}

/// The random entries' mean return for a trade, with its fixed seed (account and trip key).
pub fn work_out(account: i64, t: &Trip, rows: &[[f64; 6]], bar: i64) -> Outcome {
    let control = control_return(t, rows, bar, seed(account, &t.key));
    Outcome {
        control,
        bar_ms: bar,
        note: if control.is_some() {
            String::new()
        } else {
            "too few candles".into()
        },
    }
}

/// The synced trip of a position the live monitor saw close.
pub fn match_position<'a>(
    trips: impl Iterator<Item = &'a Trip>,
    inst: &str,
    dir: &str,
    opened_ms: i64,
) -> Option<&'a Trip> {
    let want = if dir == "short" {
        Dir::Short
    } else {
        Dir::Long
    };
    trips
        .filter(|t| t.dir == want && (t.inst == inst || inst.starts_with(&format!("{}-", t.base))))
        .filter(|t| (t.opened_ms - opened_ms).abs() <= MATCH_MS)
        .min_by_key(|t| (t.opened_ms - opened_ms).abs())
}

/// The trade panel's view of one trade.
///
/// `state`: `done` (compared), `no_prices` (no market or too few candles), `waiting` (queued, prices not there
/// yet), `queued`, or `none` (not asked for). `real` is the trade's net return on its size, `control` the
/// random entries' mean return less the trade's own fee rate per side twice (as the scorecard counts it).
pub fn view(
    trip: Option<&Trip>,
    result: Option<&sealpilot_kernel::BenchResult>,
    queued: bool,
    now: i64,
) -> Value {
    let real = trip.and_then(real_return);
    let fee = trip.map(fee_side).unwrap_or(0.0);
    match result {
        Some(r) => match r.control {
            Some(c) => {
                let control = c - 2.0 * fee;
                json!({
                    "state": "done",
                    "real": real,
                    "control": control,
                    "beat": real.map(|x| x > control),
                    "fee_side": fee,
                    "bar_ms": r.bar_ms,
                    "computed_at": r.computed_at,
                })
            }
            None => json!({"state": "no_prices", "real": real, "note": r.note}),
        },
        None => {
            let ready_at =
                trip.map(|t| t.opened_ms + SPREAD_MS + (t.closed_ms - t.opened_ms) + bar_for(t));
            json!({
                "state": if queued { if ready_at.is_some_and(|r| now < r) { "waiting" } else { "queued" } } else { "none" },
                "real": real,
                "ready_at": ready_at,
            })
        }
    }
}

/// The trade's own fee rate per side: fees over twice its size (0 when unknown).
pub fn fee_side(t: &Trip) -> f64 {
    if t.notional > 0.0 {
        (-t.fee).max(0.0) / (2.0 * t.notional)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: i64 = 60_000;

    fn trip(key: &str, open: i64, close: i64) -> Trip {
        Trip {
            key: key.into(),
            inst: "BTC-USDT-SWAP".into(),
            base: "BTC".into(),
            dir: Dir::Long,
            opened_ms: open,
            closed_ms: close,
            entry_px: 100.0,
            exit_px: 101.0,
            max_qty: 1.0,
            notional: 100.0,
            gross: 1.0,
            fee: -0.1,
            funding: 0.0,
            net: 0.9,
            liquidated: false,
            carried: false,
            leverage: None,
            facts: None,
        }
    }

    fn page(from: i64, n: i64, step: i64) -> Value {
        // Newest first, as OKX sends.
        let data: Vec<Value> = (0..n)
            .rev()
            .map(|i| {
                let ts = from + i * step;
                let p = 100.0 + i as f64 * 0.01;
                json!([
                    ts.to_string(),
                    p.to_string(),
                    p.to_string(),
                    p.to_string(),
                    p.to_string(),
                    "1"
                ])
            })
            .collect();
        json!({"code": "0", "msg": "", "data": data})
    }

    #[test]
    fn instruments_and_urls() {
        let mut t = trip("k", 0, 30 * M);
        assert_eq!(okx_inst(&t), "BTC-USDT-SWAP");
        t.inst = "1000PEPEUSDT".into();
        t.base = "pepe".into();
        assert_eq!(okx_inst(&t), "PEPE-USDT-SWAP");
        assert!(page_url("BTC-USDT-SWAP", M, 5)
            .unwrap()
            .ends_with("bar=1m&after=5&limit=100"));
        assert!(page_url("BTC&x=1", M, 5).is_none());
        assert!(page_url("BTC-USDT-SWAP", 5 * M, 5).is_none());
    }

    #[test]
    fn pages_are_read_back_to_the_start() {
        let mut urls = Vec::new();
        let start = 0;
        let end = 250 * M;
        let rows = futures_lite(fetch_range("BTC-USDT-SWAP", M, start, end, |url| {
            let after: i64 = url
                .split("after=")
                .nth(1)
                .unwrap()
                .split('&')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            urls.push(after);
            // 100 candles older than `after`.
            // History starts at -10 minutes.
            let from = (after - 100 * M).max(-10 * M);
            std::future::ready(Ok(page(from, (after - from) / M, M)))
        }))
        .unwrap();
        assert_eq!(urls[0], end);
        assert_eq!(rows.len(), 250);
        assert!(rows.windows(2).all(|w| w[0][0] < w[1][0]));
        assert_eq!(rows[0][0] as i64, 0);
    }

    #[test]
    fn errors_are_told_apart() {
        assert_eq!(
            parse_page(&json!({"code": "51001", "msg": "Instrument ID does not exist"})),
            Err(FetchError::NoMarket)
        );
        assert!(matches!(
            parse_page(&json!({"code": "50011", "msg": "Too many"})),
            Err(FetchError::Other(_))
        ));
        assert_eq!(
            parse_page(&json!({"code": "0", "data": []})).unwrap().len(),
            0
        );
    }

    #[test]
    fn ready_after_three_days_and_the_hold() {
        let t = trip("k", 0, 30 * M);
        assert!(!ready(&t, SPREAD_MS + 30 * M));
        assert!(ready(&t, SPREAD_MS + 31 * M));
    }

    #[test]
    fn same_trade_same_result() {
        // Flat-then-rising minute candles over the whole window.
        let t = trip("abc", 0, 30 * M);
        let rows: Vec<[f64; 6]> = (-(SPREAD_MS / M) - 60..SPREAD_MS / M + 120)
            .map(|i| {
                let p = 100.0 + i as f64 * 0.001;
                [(i * M) as f64, p, p, p, p, 0.0]
            })
            .collect();
        let a = work_out(1, &t, &rows, M);
        let b = work_out(1, &t, &rows, M);
        assert_eq!(a, b);
        assert!(a.control.unwrap() > 0.0);
        assert_eq!(work_out(1, &t, &rows[..5], M).note, "too few candles");
        assert!(cache_covers(rows.len(), M, -SPREAD_MS, SPREAD_MS));
        assert!(!cache_covers(10, M, -SPREAD_MS, SPREAD_MS));
    }

    #[test]
    fn positions_match_their_synced_trip() {
        let trips = [trip("a", 0, M), trip("b", 10 * M, 20 * M)];
        let m = match_position(trips.iter(), "BTC-USDT-SWAP", "long", 10 * M + 30_000).unwrap();
        assert_eq!(m.key, "b");
        assert!(match_position(trips.iter(), "BTC-USDT-SWAP", "short", 0).is_none());
    }

    #[test]
    fn the_view_takes_the_trades_fees_off_the_random_entries() {
        let t = trip("k", 0, 30 * M);
        let r = sealpilot_kernel::BenchResult {
            account: 1,
            key: "k".into(),
            control: Some(0.002),
            bar_ms: M,
            note: String::new(),
            computed_at: 1,
        };
        let v = view(Some(&t), Some(&r), false, 0);
        assert_eq!(v["state"], "done");
        assert!((v["control"].as_f64().unwrap() - (0.002 - 0.001)).abs() < 1e-12);
        assert_eq!(v["beat"], true);
        assert_eq!(view(Some(&t), None, true, 0)["state"], "waiting");
        assert_eq!(view(Some(&t), None, false, 0)["state"], "none");
    }

    /// Runs a future that never waits (the test fetch is ready at once).
    fn futures_lite<T>(f: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }
}
