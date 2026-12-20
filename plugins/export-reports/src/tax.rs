//! A year's figures per coin, for the owner's own records and their tax adviser.
//!
//! Every closed round trip (open → flat) counts once, in the year it closed (the owner's time zone), netted as
//! the app computes it everywhere else: the exchange's realized PnL for the trip's fills (FIFO from the fills for
//! imported files without one), the fees inside the trip, and the funding paid or received while it was open.
//! Funding outside any closed trip (a position still open at the year's end) is reported apart. Not tax advice.

use std::collections::{BTreeMap, HashMap};

use sealpilot_core::query::parse_date;
use sealpilot_core::Trip;
use sealpilot_kernel::IncomeRecord;
use serde::Serialize;

/// One coin's line (or the total).
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Line {
    pub asset: String,
    pub trades: usize,
    pub wins: usize,
    /// Realized PnL before fees and funding.
    pub realised: f64,
    /// Fees, signed (a cost is negative).
    pub fees: f64,
    pub funding: f64,
    /// realised + fees + funding.
    pub net: f64,
    /// Sum of the winning trips' net.
    pub gains: f64,
    /// Sum of the losing trips' net (negative).
    pub losses: f64,
}

impl Line {
    fn add(&mut self, t: &Trip) {
        self.trades += 1;
        if t.net > 0.0 {
            self.wins += 1;
            self.gains += t.net;
        } else {
            self.losses += t.net;
        }
        self.realised += t.gross;
        self.fees += t.fee;
        self.funding += t.funding;
        self.net += t.net;
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Summary {
    pub year: i64,
    pub tz_offset_min: i32,
    pub from_ms: i64,
    pub to_ms: i64,
    pub assets: Vec<Line>,
    pub total: Line,
    /// Funding paid or received in the year outside every closed trip.
    pub unattached_funding: f64,
    /// Trips opened before the account's data starts: their entry is worked back from the realized PnL.
    pub carried: usize,
    /// Trips per account.
    pub accounts: BTreeMap<i64, usize>,
}

/// Local 1 January of `year` and of the next year, in ms UTC.
pub fn year_bounds(year: i64, tz: i32) -> (i64, i64) {
    let from = parse_date(&format!("{year:04}-01-01"), tz).unwrap_or(0);
    let to = parse_date(&format!("{:04}-01-01", year + 1), tz).unwrap_or(i64::MAX);
    (from, to)
}

/// The year's summary from the trips that closed in it and the income rows paid in it.
pub fn summary(year: i64, tz: i32, trips: &[(i64, Trip)], income: &[IncomeRecord]) -> Summary {
    let (from, to) = year_bounds(year, tz);
    let mut by: BTreeMap<String, Line> = BTreeMap::new();
    let mut total = Line {
        asset: "TOTAL".into(),
        ..Default::default()
    };
    let mut carried = 0;
    let mut accounts: BTreeMap<i64, usize> = BTreeMap::new();
    let mut windows: HashMap<(i64, &str), Vec<(i64, i64)>> = HashMap::new();
    for (a, t) in trips {
        windows
            .entry((*a, t.inst.as_str()))
            .or_default()
            .push((t.opened_ms, t.closed_ms + 1000));
        if t.closed_ms < from || t.closed_ms >= to {
            continue;
        }
        let line = by.entry(t.base.to_uppercase()).or_insert_with(|| Line {
            asset: t.base.to_uppercase(),
            ..Default::default()
        });
        line.add(t);
        total.add(t);
        if t.carried {
            carried += 1;
        }
        *accounts.entry(*a).or_default() += 1;
    }
    let unattached_funding = income
        .iter()
        .filter(|i| i.kind == "funding" && i.ts >= from && i.ts < to)
        .filter(|i| {
            !windows
                .get(&(i.account, i.inst.as_str()))
                .is_some_and(|w| w.iter().any(|(o, c)| i.ts >= *o && i.ts <= *c))
        })
        .map(|i| i.amount)
        .sum();
    let mut assets: Vec<Line> = by.into_values().collect();
    assets.sort_by(|a, b| b.net.total_cmp(&a.net));
    Summary {
        year,
        tz_offset_min: tz,
        from_ms: from,
        to_ms: to,
        assets,
        total,
        unattached_funding,
        carried,
        accounts,
    }
}

/// Header of the summary as a sheet.
pub const COLUMNS: &[&str] = &[
    "asset",
    "trades",
    "wins",
    "realised_pnl_usd",
    "fees_usd",
    "funding_usd",
    "net_usd",
    "gains_usd",
    "losses_usd",
];

/// The summary's rows for a sheet (coins, then the total).
pub fn rows(s: &Summary) -> Vec<Vec<sealpilot_plugin_io_common::Cell>> {
    use sealpilot_plugin_io_common::Cell;
    s.assets
        .iter()
        .chain(std::iter::once(&s.total))
        .map(|l| {
            vec![
                Cell::text(&l.asset),
                Cell::Num(l.trades as f64),
                Cell::Num(l.wins as f64),
                Cell::Num(round2(l.realised)),
                Cell::Num(round2(l.fees)),
                Cell::Num(round2(l.funding)),
                Cell::Num(round2(l.net)),
                Cell::Num(round2(l.gains)),
                Cell::Num(round2(l.losses)),
            ]
        })
        .collect()
}

pub fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0 + 0.0
}
