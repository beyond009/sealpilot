//! An average-cost replay of fills that carry no realized result (Coinbase fills, tastytrade stock trades).
//!
//! [`Book`] walks an account's fills in time order, keeps one open lot (signed quantity, average cost) per
//! instrument and gives each closing fill its realized result, in USD. Fills are read incrementally: the book
//! remembers where it stopped (`cursor_ms` and the ids seen at that instant) and skips what it has replayed. The
//! plugins keep the book in their key-value store, so each closing fill gets its result once, across restarts.
//!
//! A fill may only close ([`Intent::Close`], or a sell where the instrument cannot go short): it never closes more
//! than the book holds, and one with nothing to close is left out (it closes a position opened before the data
//! starts, or shares that arrived by a transfer or a split).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::live::CloseResult;
use sealpilot_core::{Fill, PosSide, Side};

/// Processed fills kept for the daily result and close results.
const RECENT_MS: i64 = 8 * 86_400_000;
const RECENT_MAX: usize = 3000;

/// What a fill means to do, when the venue says (tastytrade's "Buy to Open", "Sell to Close", …).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    Open,
    Close,
    /// Not said: it opens, adds, reduces or reverses as its side and the book make it.
    Either,
}

/// One fill as the venue reported it, normalized.
#[derive(Debug, Clone, PartialEq)]
pub struct RawFill {
    pub inst: String,
    pub side: Side,
    /// Base units (coins, shares).
    pub qty: f64,
    pub px: f64,
    /// Signed fee, USD (a cost is negative).
    pub fee: f64,
    pub maker: bool,
    pub order_id: String,
    pub intent: Intent,
    /// Whether the instrument can be held short (spot coins cannot).
    pub can_short: bool,
}

/// A row of the venue's fill list: its time and id (for the cursor) and the fill, if it counts.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub ts: i64,
    pub id: String,
    pub fill: Option<RawFill>,
}

/// One open lot: signed base quantity and its average cost.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Lot {
    pub qty: f64,
    pub avg: f64,
}

/// The replay of an account's fills: where it stopped, the open lots, and processed fills (with their realized
/// result) not yet handed to the history store and of the last days.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Book {
    /// Newest fill time replayed.
    pub cursor_ms: i64,
    /// Trade ids replayed at `cursor_ms` (the next read starts there again).
    pub seen: Vec<String>,
    pub lots: BTreeMap<String, Lot>,
    /// Newest fill time handed to the history store.
    pub handed_ms: i64,
    pub pending: Vec<Fill>,
    pub recent: Vec<Fill>,
}

pub(crate) fn eps(q: f64) -> f64 {
    (q.abs() * 1e-9).max(1e-12)
}

impl Book {
    /// Replays rows (any order; already-replayed ones are skipped) and returns the processed fills.
    pub fn apply_rows(&mut self, mut rows: Vec<Row>, now_ms: i64) -> Vec<Fill> {
        rows.sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.id.cmp(&b.id)));
        let mut out = Vec::new();
        for r in rows {
            if r.ts < self.cursor_ms || (r.ts == self.cursor_ms && self.seen.contains(&r.id)) {
                continue;
            }
            if r.ts > self.cursor_ms {
                self.cursor_ms = r.ts;
                self.seen.clear();
            }
            self.seen.push(r.id.clone());
            if let Some(f) = r.fill.and_then(|f| self.replay(f, r.ts, r.id)) {
                out.push(f);
            }
        }
        self.pending.extend(out.iter().cloned());
        self.recent.extend(out.iter().cloned());
        self.recent.retain(|f| f.ts >= now_ms - RECENT_MS);
        if self.recent.len() > RECENT_MAX {
            let cut = self.recent.len() - RECENT_MAX;
            self.recent.drain(..cut);
        }
        out
    }

    fn replay(&mut self, f: RawFill, ts: i64, id: String) -> Option<Fill> {
        let (px, mut q, mut fee) = (f.px, f.qty.abs(), f.fee);
        if q <= 0.0 || px <= 0.0 || !q.is_finite() || !px.is_finite() {
            return None;
        }
        let lot = self.lots.entry(f.inst.clone()).or_default();
        let close_only = f.intent == Intent::Close || (!f.can_short && f.side == Side::Sell);
        if close_only {
            // Only what the book holds on the other side can be closed.
            let held = match f.side {
                Side::Sell => lot.qty.max(0.0),
                Side::Buy => (-lot.qty).max(0.0),
            };
            if held <= eps(held) {
                return None;
            }
            if q > held {
                fee *= held / q;
                q = held;
            }
        }
        let d = if f.side == Side::Buy { q } else { -q };
        let mut realized = 0.0;
        if lot.qty.abs() <= eps(lot.qty) || (lot.qty > 0.0) == (d > 0.0) {
            let n = lot.qty.abs() + q;
            lot.avg = (lot.qty.abs() * lot.avg + q * px) / n;
            lot.qty += d;
        } else {
            let close = q.min(lot.qty.abs());
            let sign = if lot.qty > 0.0 { 1.0 } else { -1.0 };
            realized = close * (px - lot.avg) * sign;
            let before = lot.qty;
            lot.qty += d;
            if lot.qty.abs() <= eps(before) {
                *lot = Lot::default();
            } else if (lot.qty > 0.0) != (before > 0.0) {
                // Crossed zero: the rest opens the other side at this price.
                lot.avg = px;
            }
        }
        Some(Fill {
            inst: f.inst,
            ts,
            side: f.side,
            pos_side: PosSide::Both,
            px,
            qty: q,
            fee,
            realized,
            maker: f.maker,
            trade_id: id,
            order_id: f.order_id,
        })
    }

    /// Realized results and fees of the replayed fills since `start_ms`, USD.
    pub fn realized_since(&self, start_ms: i64) -> f64 {
        self.recent
            .iter()
            .filter(|f| f.ts >= start_ms)
            .map(|f| f.realized + f.fee)
            .sum()
    }

    /// The result of a position of `inst` opened at `opened_ms`, once the replay has it flat.
    pub fn close_result(&self, inst: &str, opened_ms: i64) -> Option<CloseResult> {
        let open = self
            .lots
            .get(inst)
            .is_some_and(|l| l.qty.abs() > eps(l.qty));
        let rows: Vec<&Fill> = self
            .recent
            .iter()
            .filter(|f| f.inst == inst && f.ts >= opened_ms - 60_000)
            .collect();
        if open || rows.is_empty() {
            return None;
        }
        Some(CloseResult {
            pnl: rows.iter().map(|f| f.realized + f.fee).sum(),
            liquidated: false,
        })
    }

    /// The fills to hand to the history store; `stored_ms` is the newest fill the store has. If fills handed
    /// before were not stored, the book starts over (the replay is deterministic and the store skips fills it
    /// has), so nothing is lost.
    pub fn needs_restart(&self, stored_ms: Option<i64>) -> bool {
        self.handed_ms > stored_ms.unwrap_or(0)
    }

    pub fn hand_over(&mut self) -> Vec<Fill> {
        let out = std::mem::take(&mut self.pending);
        if let Some(t) = out.iter().map(|f| f.ts).max() {
            self.handed_ms = self.handed_ms.max(t);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(ts: i64, id: &str, side: Side, qty: f64, px: f64, intent: Intent) -> Row {
        Row {
            ts: ts * 3_600_000,
            id: id.into(),
            fill: Some(RawFill {
                inst: "AAPL".into(),
                side,
                qty,
                px,
                fee: -1.0,
                maker: false,
                order_id: format!("o{id}"),
                intent,
                can_short: true,
            }),
        }
    }

    #[test]
    fn closes_only_what_it_holds_and_reverses_on_either() {
        let mut b = Book::default();
        let out = b.apply_rows(
            vec![
                row(1, "1", Side::Buy, 10.0, 100.0, Intent::Open),
                row(2, "2", Side::Buy, 10.0, 110.0, Intent::Open),
                // Closes 20 of the 30 asked: 10 shares came from before the data.
                row(3, "3", Side::Sell, 30.0, 120.0, Intent::Close),
                // Nothing left to close.
                row(4, "4", Side::Sell, 5.0, 120.0, Intent::Close),
                row(5, "5", Side::Sell, 4.0, 50.0, Intent::Open),
                row(6, "6", Side::Buy, 4.0, 40.0, Intent::Close),
            ],
            10 * 3_600_000,
        );
        assert_eq!(out.len(), 5);
        assert_eq!(out[2].qty, 20.0);
        assert!((out[2].realized - 300.0).abs() < 1e-9, "20 × (120 − 105)");
        assert!(
            (out[2].fee + 2.0 / 3.0).abs() < 1e-9,
            "the fee scaled to the part closed"
        );
        assert!(
            (out[4].realized - 40.0).abs() < 1e-9,
            "short 4 at 50, covered at 40"
        );
        assert!(b.lots["AAPL"].qty.abs() < 1e-12);
        assert_eq!(
            b.close_result("AAPL", 5 * 3_600_000).unwrap().pnl,
            40.0 - 1.0 - 1.0
        );
        // Replaying the same rows again changes nothing.
        let again = b.apply_rows(
            vec![row(6, "6", Side::Buy, 4.0, 40.0, Intent::Close)],
            10 * 3_600_000,
        );
        assert!(again.is_empty());
    }
}
