//! SealPilot's own fills file: what `export.reports` writes as "fills" and `import.csv` reads back as is.
//!
//! One row per fill (`type` = `fill`) or per income row (`type` = `funding`, `liquidation_fee`, `other`). Times
//! are UTC; amounts are USD, signed (a cost is negative). Importing this file into an empty database rebuilds
//! the same trades, so the same statistics.

/// The header, in order.
pub const COLUMNS: &[&str] = &[
    "type",
    "account_id",
    "exchange",
    "time_utc",
    "ts_ms",
    "inst",
    "side",
    "pos_side",
    "price",
    "qty",
    "fee_usd",
    "realized_usd",
    "amount_usd",
    "maker",
    "trade_id",
    "order_id",
];

/// `type` of a fill row.
pub const FILL: &str = "fill";
/// `type`s of income rows.
pub const INCOME_KINDS: &[&str] = &["funding", "liquidation_fee", "other"];

/// The column's index.
pub fn col(name: &str) -> usize {
    COLUMNS
        .iter()
        .position(|c| *c == name)
        .unwrap_or_else(|| panic!("no native column {name}"))
}
