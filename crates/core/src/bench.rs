//! Random-entry benchmark: would entries at random times near a trade, in the same direction and
//! held as long, have done as well? Pure: the caller supplies the price candles.

use crate::{Dir, Trip};

/// Samples per trade.
pub const SAMPLES: usize = 20;
/// Random entries are drawn this far either side of the real entry.
pub const SPREAD_MS: i64 = 3 * 86_400_000;
/// Holds shorter than this use 1-minute candles, longer ones 15-minute candles.
pub const SHORT_HOLD_MS: i64 = 3_600_000;

/// The candle length a trade is benchmarked with.
pub fn bar_for(t: &Trip) -> i64 {
    if t.closed_ms - t.opened_ms < SHORT_HOLD_MS {
        60_000
    } else {
        900_000
    }
}

/// The candles needed for a trade: [start, end) in ms, aligned to the bar.
pub fn window(t: &Trip, now_ms: i64) -> (i64, i64) {
    let bar = bar_for(t);
    let hold = t.closed_ms - t.opened_ms;
    let start = (t.opened_ms - SPREAD_MS) / bar * bar;
    let end = (t.opened_ms + SPREAD_MS + hold + bar).min(now_ms) / bar * bar;
    (start, end)
}

/// SplitMix64: small, fixed and good enough to spread entries; seeded per trade so the result
/// never changes from one run to the next.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// A stable seed from the account and the trade's id.
pub fn seed(account: i64, key: &str) -> u64 {
    // FNV-1a.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in account.to_le_bytes().iter().chain(key.as_bytes()) {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Mean return before fees of `SAMPLES` random entries near the trade, same direction, same hold,
/// entering at a candle's open and leaving at the open of the candle a hold later.
/// `rows` are [open time, open, high, low, close, ...] with `bar` ms candles, oldest first.
/// None when the candles do not allow enough samples.
pub fn control_return(t: &Trip, rows: &[[f64; 6]], bar: i64, seed: u64) -> Option<f64> {
    if rows.len() < 2 {
        return None;
    }
    let hold_bars = ((t.closed_ms - t.opened_ms) as f64 / bar as f64)
        .round()
        .max(1.0) as i64;
    let lo = (t.opened_ms - SPREAD_MS) / bar * bar;
    let hi = (t.opened_ms + SPREAD_MS) / bar * bar;
    let slots = (hi - lo) / bar + 1;
    let open_at = |ts: i64| -> Option<f64> {
        rows.binary_search_by(|r| (r[0] as i64).cmp(&ts))
            .ok()
            .map(|i| rows[i][1])
            .filter(|p| p.is_finite() && *p > 0.0)
    };
    let sign = if t.dir == Dir::Long { 1.0 } else { -1.0 };
    let mut rng = Rng(seed);
    let mut got = Vec::with_capacity(SAMPLES);
    // Missing candles (a gap, a listing date, a window that reaches now) are skipped.
    for _ in 0..SAMPLES * 10 {
        if got.len() == SAMPLES {
            break;
        }
        let entry_ts = lo + (rng.next() % slots as u64) as i64 * bar;
        let (Some(a), Some(b)) = (open_at(entry_ts), open_at(entry_ts + hold_bars * bar)) else {
            continue;
        };
        got.push(sign * (b / a - 1.0));
    }
    (got.len() == SAMPLES).then(|| got.iter().sum::<f64>() / SAMPLES as f64)
}

/// The trade's own return on what it put in: net (fees and funding included) over its size.
pub fn real_return(t: &Trip) -> Option<f64> {
    (t.notional > 0.0).then_some(t.net / t.notional)
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: i64 = 60_000;

    fn trip(dir: Dir, open: i64, close: i64) -> Trip {
        Trip {
            key: "k".into(),
            inst: "BTC-USDT-SWAP".into(),
            base: "BTC".into(),
            dir,
            opened_ms: open,
            closed_ms: close,
            entry_px: 100.0,
            exit_px: 100.0,
            max_qty: 1.0,
            notional: 100.0,
            gross: 0.0,
            fee: 0.0,
            funding: 0.0,
            net: 0.0,
            liquidated: false,
            carried: false,
            leverage: None,
            facts: None,
        }
    }

    /// 1-minute candles over a week whose open rises by `step` a minute from 100.
    fn rising(step: f64) -> Vec<[f64; 6]> {
        let start = -SPREAD_MS - 60 * M;
        (0..(2 * SPREAD_MS / M + 240))
            .map(|i| {
                let p = 100.0 + step * i as f64;
                [(start + i * M) as f64, p, p, p, p, 0.0]
            })
            .collect()
    }

    #[test]
    fn a_rising_market_pays_longs_and_costs_shorts() {
        let rows = rising(0.001);
        let long = control_return(&trip(Dir::Long, 0, 30 * M), &rows, M, 7).unwrap();
        let short = control_return(&trip(Dir::Short, 0, 30 * M), &rows, M, 7).unwrap();
        assert!(long > 0.0 && (long + short).abs() < 1e-12);
    }

    #[test]
    fn same_trade_same_result_and_flat_prices_give_zero() {
        let rows = rising(0.0);
        let t = trip(Dir::Long, 0, 30 * M);
        assert_eq!(control_return(&t, &rows, M, seed(1, "a")), Some(0.0));
        let rows = rising(0.002);
        assert_eq!(
            control_return(&t, &rows, M, seed(1, "a")),
            control_return(&t, &rows, M, seed(1, "a"))
        );
    }

    #[test]
    fn too_few_candles_give_nothing() {
        let rows: Vec<[f64; 6]> = rising(0.001).into_iter().take(10).collect();
        assert_eq!(
            control_return(&trip(Dir::Long, 0, 30 * M), &rows, M, 1),
            None
        );
    }

    #[test]
    fn short_holds_use_minute_bars() {
        assert_eq!(bar_for(&trip(Dir::Long, 0, 30 * M)), M);
        assert_eq!(bar_for(&trip(Dir::Long, 0, 90 * M)), 15 * M);
        let (s, e) = window(&trip(Dir::Long, 0, 90 * M), i64::MAX);
        assert!(s <= -SPREAD_MS && e >= SPREAD_MS + 90 * M);
    }
}
