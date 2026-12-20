//! Public price candles around a trade, for the trade chart. No keys: market data only.
//!
//! A Binance trade reads Binance USDⓈ-M klines; when that fails (Binance refuses some server
//! locations with HTTP 451) or for any other venue, OKX perpetual candles of the same coin are
//! used. Prices of one coin on the two venues differ by a few basis points, which does not
//! matter at chart scale; a Binance "1000PEPE"-style contract is scaled to match.
//!
//! Bitget and Deribit trades read their own venue's candles first (the Bitget contract, the Deribit
//! instrument's TradingView chart data, or the underlying perpetual for an option).

use crate::{history::pause, Client, ExchangeError};
use serde::Serialize;
use serde_json::Value;

/// (bar length in ms, OKX bar name, Binance interval name)
const BARS: &[(i64, &str, &str)] = &[
    (60_000, "1m", "1m"),
    (180_000, "3m", "3m"),
    (300_000, "5m", "5m"),
    (900_000, "15m", "15m"),
    (1_800_000, "30m", "30m"),
    (3_600_000, "1H", "1h"),
    (7_200_000, "2H", "2h"),
    (14_400_000, "4H", "4h"),
    (21_600_000, "6H", "6h"),
    (43_200_000, "12H", "12h"),
    (86_400_000, "1Dutc", "1d"),
];

/// Aim for about this many bars over the trade, padding included.
const TARGET_BARS: i64 = 220;

#[derive(Debug, Clone, Serialize)]
pub struct Candles {
    /// "binance" or "okx"
    pub source: String,
    /// The instrument the candles belong to, as the source names it.
    pub inst: String,
    pub bar_ms: i64,
    /// [open time ms, open, high, low, close, volume], oldest first.
    pub rows: Vec<[f64; 6]>,
}

/// The bar length and the window to load for a trade open from `from_ms` to `to_ms`.
pub fn window(from_ms: i64, to_ms: i64, now_ms: i64) -> (usize, i64, i64) {
    let span = (to_ms - from_ms).max(60_000);
    // The trade takes about the middle 45% of the chart.
    let total = span * 100 / 45;
    let i = BARS
        .iter()
        .position(|b| total / b.0 <= TARGET_BARS)
        .unwrap_or(BARS.len() - 1);
    let bar = BARS[i].0;
    let pad = ((total - span) / 2).max(bar * 20);
    let start = (from_ms - pad) / bar * bar;
    let end = (to_ms + pad).min(now_ms);
    (i, start, end)
}

/// Leading multiplier of a Binance contract such as 1000PEPEUSDT (1000) or 1MBABYDOGEUSDT (1e6).
fn binance_multiplier(inst: &str) -> f64 {
    if inst.starts_with("1M") {
        return 1e6;
    }
    let digits: String = inst.chars().take_while(|c| c.is_ascii_digit()).collect();
    match digits.parse::<f64>() {
        Ok(n) if n > 1.0 => n,
        _ => 1.0,
    }
}

fn f(v: &Value) -> f64 {
    v.as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| v.as_f64())
        .unwrap_or(f64::NAN)
}

fn safe(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 40
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Rows of a Bitget candle answer: `[time, open, high, low, close, base volume, quote volume]` strings.
pub fn bitget_candle_rows(v: &Value) -> Vec<[f64; 6]> {
    v.get("data")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|k| {
                    let k = k.as_array()?;
                    Some([
                        f(k.first()?),
                        f(k.get(1)?),
                        f(k.get(2)?),
                        f(k.get(3)?),
                        f(k.get(4)?),
                        f(k.get(5)?),
                    ])
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Rows of a Deribit TradingView answer (parallel arrays `ticks`, `open`, ... `volume`).
pub fn deribit_candle_rows(v: &Value) -> Vec<[f64; 6]> {
    let col = |k: &str| {
        v.get(k)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let (t, o, h, l, c, vol) = (
        col("ticks"),
        col("open"),
        col("high"),
        col("low"),
        col("close"),
        col("volume"),
    );
    (0..t.len())
        .filter_map(|i| {
            let r = [
                f(&t[i]),
                f(o.get(i)?),
                f(h.get(i)?),
                f(l.get(i)?),
                f(c.get(i)?),
                vol.get(i).map(f).unwrap_or(0.0),
            ];
            r.iter().all(|x| x.is_finite()).then_some(r)
        })
        .collect()
}

impl Client {
    /// Candles around a trade. `venue` is the account's exchange ("binance", "okx", ...),
    /// `inst` its instrument name there and `base` the coin.
    pub async fn trade_candles(
        &self,
        venue: &str,
        inst: &str,
        base: &str,
        from_ms: i64,
        to_ms: i64,
        now_ms: i64,
    ) -> Result<Candles, ExchangeError> {
        if !safe(inst) || !safe(base) || to_ms < from_ms {
            return Err(ExchangeError::Refused("bad instrument or range".into()));
        }
        let mut first_err = None;
        let own = match venue {
            "binance" => Some(
                self.binance_trade_candles(inst, base, from_ms, to_ms, now_ms)
                    .await,
            ),
            "bitget" => Some(
                self.bitget_trade_candles(inst, base, from_ms, to_ms, now_ms)
                    .await,
            ),
            "deribit" => Some(
                self.deribit_trade_candles(inst, base, from_ms, to_ms, now_ms)
                    .await,
            ),
            _ => None,
        };
        if let Some(own) = own {
            match own {
                Ok(c) if !c.rows.is_empty() => return Ok(c),
                Ok(_) => {}
                Err(e) => first_err = Some(e),
            }
        }
        match self
            .okx_trade_candles(venue, inst, base, from_ms, to_ms, now_ms)
            .await
        {
            Ok(c) => Ok(c),
            Err(e) => Err(first_err.unwrap_or(e)),
        }
    }

    /// The Binance half of [`Client::trade_candles`]: Binance's own futures candles.
    pub async fn binance_trade_candles(
        &self,
        inst: &str,
        base: &str,
        from_ms: i64,
        to_ms: i64,
        now_ms: i64,
    ) -> Result<Candles, ExchangeError> {
        if !safe(inst) || !safe(base) || to_ms < from_ms {
            return Err(ExchangeError::Refused("bad instrument or range".into()));
        }
        let (i, start, end) = window(from_ms, to_ms, now_ms);
        self.binance_klines(inst, i, start, end).await
    }

    /// The OKX half of [`Client::trade_candles`]: the coin's OKX perpetual, scaled for Binance's 1000x coins.
    pub async fn okx_trade_candles(
        &self,
        venue: &str,
        inst: &str,
        base: &str,
        from_ms: i64,
        to_ms: i64,
        now_ms: i64,
    ) -> Result<Candles, ExchangeError> {
        if !safe(inst) || !safe(base) || to_ms < from_ms {
            return Err(ExchangeError::Refused("bad instrument or range".into()));
        }
        let (i, start, end) = window(from_ms, to_ms, now_ms);
        let scale = if venue == "binance" {
            binance_multiplier(inst)
        } else {
            1.0
        };
        // OKX names (BTC-USDT-SWAP) are used as they are; Deribit's (BTC-PERPETUAL) are not OKX names.
        let okx_inst = if inst.ends_with("-SWAP") || (inst.contains('-') && venue != "deribit") {
            inst.to_string()
        } else {
            format!("{}-USDT-SWAP", base.to_uppercase())
        };
        self.okx_candles(&okx_inst, i, start, end, scale).await
    }

    /// Bitget's own USDT-M candles (`/api/v2/mix/market/history-candles`, at most 200 bars a request).
    pub async fn bitget_trade_candles(
        &self,
        inst: &str,
        base: &str,
        from_ms: i64,
        to_ms: i64,
        now_ms: i64,
    ) -> Result<Candles, ExchangeError> {
        if !safe(inst) || !safe(base) || to_ms < from_ms {
            return Err(ExchangeError::Refused("bad instrument or range".into()));
        }
        let (mut i, start, end) = window(from_ms, to_ms, now_ms);
        // Bitget has no 2-hour bar: one hour, over more requests.
        if BARS[i].1 == "2H" {
            i -= 1;
        }
        let (bar, okx_name, _) = BARS[i];
        let granularity = match okx_name {
            "1Dutc" => "1D",
            n => n,
        };
        let mut rows: Vec<[f64; 6]> = Vec::new();
        let mut until = end;
        for page in 0..12 {
            if page > 0 {
                pause(120).await;
            }
            let from = (until - 200 * bar).max(start);
            let v = self
                .public_get(&format!(
                    "{}/api/v2/mix/market/history-candles?symbol={inst}&productType=USDT-FUTURES&granularity={granularity}&startTime={from}&endTime={until}&limit=200",
                    self.bitget_base
                ))
                .await?;
            if v.get("code")
                .and_then(Value::as_str)
                .is_some_and(|c| c != "00000")
            {
                let msg = v.get("msg").and_then(Value::as_str).unwrap_or("no candles");
                return Err(ExchangeError::Refused(format!("{inst}: {msg}")));
            }
            rows.extend(bitget_candle_rows(&v));
            if from <= start {
                break;
            }
            until = from;
        }
        rows.sort_by(|a, b| a[0].total_cmp(&b[0]));
        rows.dedup_by(|a, b| a[0] == b[0]);
        rows.retain(|r| r.iter().all(|x| x.is_finite()));
        Ok(Candles {
            source: "bitget".into(),
            inst: inst.to_string(),
            bar_ms: bar,
            rows,
        })
    }

    /// Deribit's own candles (`public/get_tradingview_chart_data`); an option charts its underlying perpetual.
    pub async fn deribit_trade_candles(
        &self,
        inst: &str,
        base: &str,
        from_ms: i64,
        to_ms: i64,
        now_ms: i64,
    ) -> Result<Candles, ExchangeError> {
        if !safe(inst) || !safe(base) || to_ms < from_ms {
            return Err(ExchangeError::Refused("bad instrument or range".into()));
        }
        let inst = if crate::deribit::deribit_is_option(inst) {
            format!("{}-PERPETUAL", crate::deribit::deribit_base(inst))
        } else {
            inst.to_string()
        };
        let (i, start, end) = window(from_ms, to_ms, now_ms);
        let (bar, _, _) = BARS[i];
        let resolution = match bar / 60_000 {
            1440 => "1D".to_string(),
            m => m.to_string(),
        };
        let v = self
            .deribit_public(
                "get_tradingview_chart_data",
                &[
                    ("instrument_name", inst.clone()),
                    ("start_timestamp", start.to_string()),
                    ("end_timestamp", end.to_string()),
                    ("resolution", resolution),
                ],
            )
            .await?;
        Ok(Candles {
            source: "deribit".into(),
            inst,
            bar_ms: bar,
            rows: deribit_candle_rows(&v),
        })
    }

    async fn binance_klines(
        &self,
        inst: &str,
        i: usize,
        start: i64,
        end: i64,
    ) -> Result<Candles, ExchangeError> {
        let (bar, _, interval) = BARS[i];
        let v = self
            .public_get(&format!(
                "{}/fapi/v1/klines?symbol={inst}&interval={interval}&startTime={start}&endTime={end}&limit=1500",
                self.binance_fapi_base
            ))
            .await?;
        let Some(arr) = v.as_array() else {
            return Err(ExchangeError::Refused(
                v.get("msg")
                    .and_then(Value::as_str)
                    .unwrap_or("no candles")
                    .to_string(),
            ));
        };
        let rows = arr
            .iter()
            .filter_map(|k| {
                let k = k.as_array()?;
                Some([
                    k.first()?.as_f64()?,
                    f(k.get(1)?),
                    f(k.get(2)?),
                    f(k.get(3)?),
                    f(k.get(4)?),
                    f(k.get(5)?),
                ])
            })
            .collect();
        Ok(Candles {
            source: "binance".into(),
            inst: inst.to_string(),
            bar_ms: bar,
            rows,
        })
    }

    /// OKX perpetual candles from `start` to `end` (ms), 1-minute or 15-minute, oldest first.
    /// For the random-entry benchmark: a week of minutes is many pages, read slowly.
    pub async fn okx_range(
        &self,
        inst: &str,
        bar_ms: i64,
        start: i64,
        end: i64,
    ) -> Result<Vec<[f64; 6]>, ExchangeError> {
        if !safe(inst) || end <= start {
            return Err(ExchangeError::Refused("bad instrument or range".into()));
        }
        let name = match bar_ms {
            60_000 => "1m",
            900_000 => "15m",
            _ => return Err(ExchangeError::Refused("bar must be 1m or 15m".into())),
        };
        let mut rows: Vec<[f64; 6]> = Vec::new();
        let mut after = end;
        let pages = ((end - start) / bar_ms / 100 + 2).min(200);
        for page in 0..pages {
            if page > 0 {
                pause(150).await;
            }
            let v = self
                .public_get(&format!(
                    "{}/api/v5/market/history-candles?instId={inst}&bar={name}&after={after}&limit=100",
                    self.okx_base
                ))
                .await?;
            if v.get("code")
                .and_then(Value::as_str)
                .is_some_and(|c| c != "0")
            {
                let msg = v.get("msg").and_then(Value::as_str).unwrap_or("no candles");
                return Err(ExchangeError::Refused(format!("{inst}: {msg}")));
            }
            let data = v
                .get("data")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if data.is_empty() {
                break;
            }
            for k in &data {
                let Some(k) = k.as_array() else { continue };
                rows.push([f(&k[0]), f(&k[1]), f(&k[2]), f(&k[3]), f(&k[4]), f(&k[5])]);
            }
            let oldest = rows.last().map(|r| r[0] as i64).unwrap_or(start);
            if oldest <= start || data.len() < 100 {
                break;
            }
            after = oldest;
        }
        rows.retain(|r| {
            r[0] as i64 >= start && (r[0] as i64) < end && r.iter().all(|x| x.is_finite())
        });
        rows.sort_by(|a, b| a[0].total_cmp(&b[0]));
        rows.dedup_by(|a, b| a[0] == b[0]);
        Ok(rows)
    }

    /// OKX returns at most 100 candles per call, newest first, older than `after`.
    async fn okx_candles(
        &self,
        inst: &str,
        i: usize,
        start: i64,
        end: i64,
        scale: f64,
    ) -> Result<Candles, ExchangeError> {
        let (bar, name, _) = BARS[i];
        let mut rows: Vec<[f64; 6]> = Vec::new();
        let mut after = end + bar;
        for page in 0..6 {
            if page > 0 {
                pause(120).await;
            }
            let v = self
                .public_get(&format!(
                    "{}/api/v5/market/history-candles?instId={inst}&bar={name}&after={after}&limit=100",
                    self.okx_base
                ))
                .await?;
            if v.get("code")
                .and_then(Value::as_str)
                .is_some_and(|c| c != "0")
            {
                let msg = v.get("msg").and_then(Value::as_str).unwrap_or("no candles");
                return Err(ExchangeError::Refused(format!("{inst}: {msg}")));
            }
            let data = v
                .get("data")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if data.is_empty() {
                break;
            }
            for k in &data {
                let Some(k) = k.as_array() else { continue };
                let t = f(&k[0]);
                rows.push([
                    t,
                    f(&k[1]) * scale,
                    f(&k[2]) * scale,
                    f(&k[3]) * scale,
                    f(&k[4]) * scale,
                    f(&k[5]),
                ]);
            }
            let oldest = rows.last().map(|r| r[0] as i64).unwrap_or(start);
            if oldest <= start || data.len() < 100 {
                break;
            }
            after = oldest;
        }
        rows.retain(|r| r[0] as i64 >= start && r.iter().all(|x| x.is_finite()));
        rows.sort_by(|a, b| a[0].total_cmp(&b[0]));
        rows.dedup_by(|a, b| a[0] == b[0]);
        Ok(Candles {
            source: "okx".into(),
            inst: inst.to_string(),
            bar_ms: bar,
            rows,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_picks_a_bar_that_fits() {
        let h = 3_600_000;
        // A 2-hour trade: 1-minute bars would be too many, 3-minute bars fit.
        let (i, start, end) = window(0, 2 * h, 100 * h);
        assert_eq!(BARS[i].0, 180_000);
        assert!(start < 0 && end > 2 * h);
        assert!((end - start) / BARS[i].0 <= TARGET_BARS + 40);
        // A 40-day trade uses 6-hour bars or longer.
        let (i, _, _) = window(0, 40 * 24 * h, 1000 * 24 * h);
        assert!(BARS[i].0 >= 6 * h);
        // The window never reaches past now.
        let (_, _, end) = window(0, h, h + 1);
        assert_eq!(end, h + 1);
    }

    #[test]
    fn binance_contract_multipliers() {
        assert_eq!(binance_multiplier("1000PEPEUSDT"), 1000.0);
        assert_eq!(binance_multiplier("1MBABYDOGEUSDT"), 1e6);
        assert_eq!(binance_multiplier("BTCUSDT"), 1.0);
    }

    #[test]
    fn refuses_odd_instruments() {
        assert!(!safe("BTC/USDT?x=1"));
        assert!(safe("BTC-USDT-SWAP"));
    }
}
