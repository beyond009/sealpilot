//! Rebuilding round trips (open → flat) from fills.
//!
//! One-way mode: a trip opens when the position leaves zero and closes when it returns to zero; a fill that
//! crosses zero closes one trip and opens the next. Hedge mode: LONG and SHORT sides are tracked apart; closes
//! beyond what was opened inside the data belong to a position opened before the data starts ("carried"):
//! its entry price is worked back from the realized PnL and its open time is unknown.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Buy,
    Sell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PosSide {
    Both,
    Long,
    Short,
}

pub use sealpilot_rules::Dir;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub inst: String,
    pub ts: i64,
    pub side: Side,
    pub pos_side: PosSide,
    pub px: f64,
    /// Base-asset quantity.
    pub qty: f64,
    /// Signed fee in USD (a cost is negative).
    pub fee: f64,
    /// Realized PnL reported by the exchange for this fill (USD).
    pub realized: f64,
    pub maker: bool,
    pub trade_id: String,
    pub order_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncomeKind {
    Funding,
    /// Insurance-fund clearance fee charged on liquidation.
    LiquidationFee,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Income {
    pub ts: i64,
    pub kind: IncomeKind,
    pub inst: String,
    pub amount: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FillFacts {
    pub fills: u32,
    pub orders: u32,
    /// Share of the traded quantity filled as taker.
    pub taker_share: f64,
    pub adds: u32,
    /// Adds made at a worse price than the average entry (adding to a loser).
    pub adds_loser: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trip {
    /// Stable id inside one account (first fill's trade id, or the exchange's position id).
    pub key: String,
    pub inst: String,
    pub base: String,
    pub dir: Dir,
    pub opened_ms: i64,
    pub closed_ms: i64,
    pub entry_px: f64,
    pub exit_px: f64,
    /// Largest size held, base asset.
    pub max_qty: f64,
    /// max_qty × entry price.
    pub notional: f64,
    pub gross: f64,
    /// Fees, including liquidation fees (negative = cost).
    pub fee: f64,
    pub funding: f64,
    pub net: f64,
    pub liquidated: bool,
    /// Opened before the data starts: open time and entry are estimates.
    pub carried: bool,
    pub leverage: Option<f64>,
    pub facts: Option<FillFacts>,
}

impl Trip {
    pub fn hold_ms(&self) -> i64 {
        (self.closed_ms - self.opened_ms).max(0)
    }
}

/// Strip quote currency and 1000-style multipliers: "1000PEPEUSDT" → "PEPE", "ETH-USDT-SWAP" → "ETH".
pub fn base_of(inst: &str) -> String {
    // Kraken Futures: "PF_XBTUSD" (perpetual), "FF_ETHUSD_250926" (fixed maturity); XBT is Kraken's Bitcoin.
    for p in ["PF_", "FF_", "PI_", "FI_"] {
        if let Some(rest) = inst.strip_prefix(p) {
            let pair = rest.split('_').next().unwrap_or(rest);
            let b = pair.strip_suffix("USD").unwrap_or(pair);
            return if b == "XBT" {
                "BTC".into()
            } else {
                b.to_string()
            };
        }
    }
    if let Some((b, _)) = inst.split_once(['-', '_']) {
        return b.to_string();
    }
    let mut s = inst;
    for q in ["USDT", "USDC", "BUSD", "FDUSD", "USD"] {
        if let Some(x) = s.strip_suffix(q) {
            s = x;
            break;
        }
    }
    for p in ["1000000", "100000", "10000", "1000"] {
        if let Some(x) = s.strip_prefix(p) {
            if !x.is_empty() {
                return x.to_string();
            }
        }
    }
    s.to_string()
}

#[derive(Debug, Clone)]
struct Open {
    key: String,
    dir: Dir,
    opened_ms: i64,
    last_ms: i64,
    oq: f64,
    oc: f64,
    cq: f64,
    cc: f64,
    max: f64,
    gross: f64,
    fee: f64,
    carried: bool,
}

impl Open {
    fn new(dir: Dir, f: &Fill) -> Self {
        Self {
            key: f.trade_id.clone(),
            dir,
            opened_ms: f.ts,
            last_ms: f.ts,
            oq: 0.0,
            oc: 0.0,
            cq: 0.0,
            cc: 0.0,
            max: 0.0,
            gross: 0.0,
            fee: 0.0,
            carried: false,
        }
    }

    fn finish(self, inst: &str, income: &[&Income]) -> Trip {
        let entry = if self.oq > 0.0 {
            self.oc / self.oq
        } else {
            0.0
        };
        let exit = if self.cq > 0.0 {
            self.cc / self.cq
        } else {
            0.0
        };
        // Funding lands every few hours; a payment within a second of the last fill still belongs to the trip.
        let funding: f64 = income
            .iter()
            .filter(|i| {
                i.kind == IncomeKind::Funding
                    && i.ts >= self.opened_ms
                    && i.ts <= self.last_ms + 1000
            })
            .map(|i| i.amount)
            .sum();
        let liq: Vec<f64> = income
            .iter()
            .filter(|i| {
                i.kind == IncomeKind::LiquidationFee
                    && i.ts >= self.opened_ms
                    && i.ts <= self.last_ms + 60_000
            })
            .map(|i| i.amount)
            .collect();
        let liq_fee: f64 = liq.iter().sum();
        let fee = self.fee + liq_fee;
        Trip {
            key: self.key,
            inst: inst.to_string(),
            base: base_of(inst),
            dir: self.dir,
            opened_ms: self.opened_ms,
            closed_ms: self.last_ms,
            entry_px: entry,
            exit_px: exit,
            max_qty: self.max,
            notional: self.max * entry,
            gross: self.gross,
            fee,
            funding,
            net: self.gross + fee + funding,
            liquidated: !liq.is_empty(),
            carried: self.carried,
            leverage: None,
            facts: None,
        }
    }
}

/// Trade ids are numbers on both exchanges; compare them as numbers ("9" before "10").
fn id_order(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(x), Ok(y)) => x.cmp(&y),
        _ => a.cmp(b),
    }
}

fn eps(max: f64) -> f64 {
    (max * 1e-9).max(1e-9)
}

/// Closed round trips of one account. Open positions (not back to zero at the end of the data) are left out.
pub fn build_trips(fills: &[Fill], income: &[Income]) -> Vec<Trip> {
    use std::collections::BTreeMap;
    let mut groups: BTreeMap<(String, &'static str), Vec<&Fill>> = BTreeMap::new();
    for f in fills {
        let side = match f.pos_side {
            PosSide::Both => "BOTH",
            PosSide::Long => "LONG",
            PosSide::Short => "SHORT",
        };
        groups.entry((f.inst.clone(), side)).or_default().push(f);
    }
    let mut by_inst: BTreeMap<&str, Vec<&Income>> = BTreeMap::new();
    for i in income {
        by_inst.entry(i.inst.as_str()).or_default().push(i);
    }
    let mut out = Vec::new();
    for ((inst, side), mut fl) in groups {
        fl.sort_by(|a, b| {
            a.ts.cmp(&b.ts)
                .then_with(|| id_order(&a.trade_id, &b.trade_id))
        });
        let inc = by_inst.get(inst.as_str()).cloned().unwrap_or_default();
        let trips = match side {
            "LONG" => hedge(&inst, Dir::Long, &fl, &inc),
            "SHORT" => hedge(&inst, Dir::Short, &fl, &inc),
            _ => one_way(&inst, &fl, &inc),
        };
        out.extend(trips);
    }
    let mut out = attach_facts(out, fills);
    out.sort_by_key(|t| t.opened_ms);
    out
}

fn one_way(inst: &str, fl: &[&Fill], inc: &[&Income]) -> Vec<Trip> {
    let mut out = Vec::new();
    let mut q = 0.0f64;
    let mut cur: Option<Open> = None;
    for f in fl {
        let d = if f.side == Side::Buy { f.qty } else { -f.qty };
        let c =
            cur.get_or_insert_with(|| Open::new(if d > 0.0 { Dir::Long } else { Dir::Short }, f));
        let opening = (d > 0.0) == (c.dir == Dir::Long);
        let before = q;
        q += d;
        // A fill that crosses zero: the part up to zero closes this trip, the rest opens the next one.
        let crosses = (before > 0.0 && q < -eps(c.max)) || (before < 0.0 && q > eps(c.max));
        let close_part = if crosses { before.abs() } else { f.qty };
        let share = if f.qty > 0.0 { close_part / f.qty } else { 1.0 };
        if opening {
            c.oq += f.qty;
            c.oc += f.qty * f.px;
        } else {
            c.cq += close_part;
            c.cc += close_part * f.px;
        }
        c.max = c.max.max(if crosses { before.abs() } else { q.abs() });
        c.gross += f.realized;
        c.fee += f.fee * share;
        c.last_ms = f.ts;
        if crosses || q.abs() <= eps(c.max) {
            let done = cur.take().expect("open trip");
            out.push(done.finish(inst, inc));
            if crosses {
                let mut n = Open::new(if q > 0.0 { Dir::Long } else { Dir::Short }, f);
                n.key = format!("{}~", f.trade_id);
                n.oq = q.abs();
                n.oc = q.abs() * f.px;
                n.max = q.abs();
                n.fee = f.fee * (1.0 - share);
                cur = Some(n);
            } else {
                q = 0.0;
            }
        }
    }
    out
}

fn hedge(inst: &str, dir: Dir, fl: &[&Fill], inc: &[&Income]) -> Vec<Trip> {
    let opens = if dir == Dir::Long {
        Side::Buy
    } else {
        Side::Sell
    };
    let mut out = Vec::new();
    let mut q = 0.0f64;
    let mut cur: Option<Open> = None;
    let mut carried: Option<Open> = None;
    for f in fl {
        if f.side == opens {
            let c = cur.get_or_insert_with(|| Open::new(dir, f));
            c.oq += f.qty;
            c.oc += f.qty * f.px;
            q += f.qty;
            c.max = c.max.max(q);
            c.fee += f.fee;
            c.gross += f.realized;
            c.last_ms = f.ts;
            continue;
        }
        let take = f.qty.min(q);
        if take > 1e-12 {
            let share = take / f.qty;
            let c = cur.as_mut().expect("open trip when q > 0");
            c.cq += take;
            c.cc += take * f.px;
            c.gross += f.realized * share;
            c.fee += f.fee * share;
            c.last_ms = f.ts;
            q -= take;
            if q <= eps(c.max) {
                out.push(cur.take().expect("open trip").finish(inst, inc));
                q = 0.0;
            }
        }
        let rest = f.qty - take;
        if rest > 1e-12 {
            let share = rest / f.qty;
            let c = carried.get_or_insert_with(|| {
                let mut o = Open::new(dir, f);
                o.carried = true;
                o.key = format!("{}^", f.trade_id);
                o
            });
            let pnl = f.realized * share;
            c.cq += rest;
            c.cc += rest * f.px;
            c.oq += rest;
            // Entry worked back from realized PnL: long pnl = (exit − entry) × qty.
            c.oc += rest * f.px - if dir == Dir::Long { pnl } else { -pnl };
            c.max += rest;
            c.gross += pnl;
            c.fee += f.fee * share;
            c.last_ms = f.ts;
        }
    }
    let mut all: Vec<Trip> = carried.into_iter().map(|c| c.finish(inst, inc)).collect();
    all.extend(out);
    all
}

/// Taker share and adds made while under water, from the fills inside the trip's time window.
pub fn fill_facts(trip: &Trip, fills: &[&Fill]) -> Option<FillFacts> {
    if fills.is_empty() {
        return None;
    }
    let open_side = if trip.dir == Dir::Long {
        Side::Buy
    } else {
        Side::Sell
    };
    let total: f64 = fills.iter().map(|f| f.qty).sum();
    let taker: f64 = fills.iter().filter(|f| !f.maker).map(|f| f.qty).sum();
    // Group fills into orders: one order may fill in many pieces.
    let mut orders: Vec<(String, Side, f64, f64, i64)> = Vec::new();
    for f in fills {
        match orders
            .iter_mut()
            .find(|o| o.0 == f.order_id && !f.order_id.is_empty())
        {
            Some(o) => {
                o.2 += f.qty;
                o.3 += f.qty * f.px;
            }
            None => orders.push((f.order_id.clone(), f.side, f.qty, f.qty * f.px, f.ts)),
        }
    }
    orders.sort_by_key(|o| o.4);
    let (mut qty, mut cost) = (0.0f64, 0.0f64);
    let (mut adds, mut adds_loser) = (0u32, 0u32);
    for (_, side, sz, value, _) in &orders {
        let px = if *sz > 0.0 { value / sz } else { 0.0 };
        if *side == open_side {
            if qty > 0.0 {
                adds += 1;
                let avg = cost / qty;
                if (trip.dir == Dir::Long && px < avg) || (trip.dir == Dir::Short && px > avg) {
                    adds_loser += 1;
                }
            }
            qty += sz;
            cost += sz * px;
        } else if qty > 0.0 {
            cost -= cost / qty * sz.min(qty);
            qty = (qty - sz).max(0.0);
        }
    }
    Some(FillFacts {
        fills: fills.len() as u32,
        orders: orders.len() as u32,
        taker_share: if total > 0.0 { taker / total } else { 0.0 },
        adds,
        adds_loser,
    })
}

/// Attach fill facts to trips, using the fills of the same instrument (and side, in hedge mode) inside each trip.
pub fn attach_facts(mut trips: Vec<Trip>, fills: &[Fill]) -> Vec<Trip> {
    for t in trips.iter_mut() {
        let open_side = if t.dir == Dir::Long {
            Side::Buy
        } else {
            Side::Sell
        };
        let fl: Vec<&Fill> = fills
            .iter()
            .filter(|f| f.inst == t.inst && f.ts >= t.opened_ms && f.ts <= t.closed_ms)
            .filter(|f| match f.pos_side {
                PosSide::Both => true,
                PosSide::Long => t.dir == Dir::Long,
                PosSide::Short => t.dir == Dir::Short,
            })
            // In one-way mode another trip may share the boundary fill; keep fills that fit this trip's side logic.
            .filter(|f| f.pos_side != PosSide::Both || f.ts > t.opened_ms || f.side == open_side)
            .collect();
        t.facts = fill_facts(t, &fl);
    }
    trips
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn fill(
        ts: i64,
        side: Side,
        ps: PosSide,
        px: f64,
        qty: f64,
        realized: f64,
        id: &str,
        order: &str,
    ) -> Fill {
        Fill {
            inst: "ETHUSDT".into(),
            ts,
            side,
            pos_side: ps,
            px,
            qty,
            fee: -0.1,
            realized,
            maker: false,
            trade_id: id.into(),
            order_id: order.into(),
        }
    }

    #[test]
    fn base_names() {
        assert_eq!(base_of("1000PEPEUSDT"), "PEPE");
        assert_eq!(base_of("ETH-USDT-SWAP"), "ETH");
        assert_eq!(base_of("BTCUSDC"), "BTC");
        assert_eq!(base_of("BTC_USDT"), "BTC");
        assert_eq!(base_of("PF_XBTUSD"), "BTC");
        assert_eq!(base_of("FF_ETHUSD_250926"), "ETH");
        assert_eq!(base_of("BIT-28JUL23-CDE"), "BIT");
    }

    #[test]
    fn one_way_round_trip_with_add_to_loser() {
        let f = vec![
            fill(1, Side::Buy, PosSide::Both, 100.0, 1.0, 0.0, "1", "a"),
            fill(2, Side::Buy, PosSide::Both, 90.0, 1.0, 0.0, "2", "b"),
            fill(3, Side::Sell, PosSide::Both, 98.0, 2.0, 6.0, "3", "c"),
        ];
        let inc = vec![Income {
            ts: 2,
            kind: IncomeKind::Funding,
            inst: "ETHUSDT".into(),
            amount: -0.5,
        }];
        let t = build_trips(&f, &inc);
        assert_eq!(t.len(), 1);
        let t = &t[0];
        assert_eq!(t.dir, Dir::Long);
        assert!((t.entry_px - 95.0).abs() < 1e-9);
        assert!((t.max_qty - 2.0).abs() < 1e-9);
        assert!((t.net - (6.0 - 0.3 - 0.5)).abs() < 1e-9);
        let facts = t.facts.as_ref().unwrap();
        assert_eq!((facts.adds, facts.adds_loser, facts.orders), (1, 1, 3));
    }

    #[test]
    fn one_way_flip_splits_trips() {
        let f = vec![
            fill(1, Side::Buy, PosSide::Both, 100.0, 1.0, 0.0, "1", "a"),
            fill(2, Side::Sell, PosSide::Both, 110.0, 3.0, 10.0, "2", "b"),
            fill(3, Side::Buy, PosSide::Both, 105.0, 2.0, 10.0, "3", "c"),
        ];
        let t = build_trips(&f, &[]);
        assert_eq!(t.len(), 2);
        assert_eq!((t[0].dir, t[1].dir), (Dir::Long, Dir::Short));
        assert!((t[1].entry_px - 110.0).abs() < 1e-9);
        assert!((t[1].max_qty - 2.0).abs() < 1e-9);
        // the flip fill's fee is split by quantity: 1/3 to the long, 2/3 to the short
        assert!((t[0].fee - (-0.1 - 0.1 / 3.0)).abs() < 1e-9);
    }

    #[test]
    fn hedge_mode_with_carried_position() {
        // Closes 1 more than opened inside the data: that part was opened before the data starts.
        let f = vec![
            fill(5, Side::Sell, PosSide::Long, 120.0, 1.0, 20.0, "1", "a"),
            fill(6, Side::Buy, PosSide::Long, 110.0, 1.0, 0.0, "2", "b"),
            fill(7, Side::Sell, PosSide::Long, 115.0, 1.0, 5.0, "3", "c"),
        ];
        let t = build_trips(&f, &[]);
        assert_eq!(t.len(), 2);
        let carried = t.iter().find(|t| t.carried).unwrap();
        assert!(
            (carried.entry_px - 100.0).abs() < 1e-9,
            "entry worked back from pnl: {}",
            carried.entry_px
        );
        let normal = t.iter().find(|t| !t.carried).unwrap();
        assert!((normal.gross - 5.0).abs() < 1e-9);
    }

    #[test]
    fn liquidation_fee_marks_trip() {
        let f = vec![
            fill(1, Side::Buy, PosSide::Both, 100.0, 1.0, 0.0, "1", "a"),
            fill(1000, Side::Sell, PosSide::Both, 50.0, 1.0, -50.0, "2", "b"),
        ];
        let inc = vec![Income {
            ts: 1500,
            kind: IncomeKind::LiquidationFee,
            inst: "ETHUSDT".into(),
            amount: -3.0,
        }];
        let t = build_trips(&f, &inc);
        assert!(t[0].liquidated);
        assert!((t[0].fee - (-0.2 - 3.0)).abs() < 1e-9);
    }

    #[test]
    fn open_position_at_the_end_is_left_out() {
        let f = vec![fill(1, Side::Buy, PosSide::Both, 100.0, 1.0, 0.0, "1", "a")];
        assert!(build_trips(&f, &[]).is_empty());
    }
}
