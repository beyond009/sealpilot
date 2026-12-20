//! From an uploaded file to fills and income rows.
//!
//! The file is read row by row (CSV through the `csv` reader, XLSX through `io_common::xlsx`); each data row is
//! turned into one [`Record`] or a [`RowError`] as it is read, so the table itself is never held. Limits:
//! [`MAX_BYTES`] per file (checked before parsing), [`MAX_ROWS`] data rows.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, Result};
use sealpilot_kernel::events::Side;
use sealpilot_kernel::exchange::{HistFill, HistIncome, IncomeKind, PosSide};
use serde::{Deserialize, Serialize};

use crate::formats::{self, Field, Format, Mapping, RowKind};
use sealpilot_plugin_io_common::{text, xlsx};

/// Largest file accepted, bytes.
pub const MAX_BYTES: usize = 20 << 20;
/// Most data rows in one file.
pub const MAX_ROWS: usize = 200_000;
/// Rows of the file searched for the header (exports often start with a title or a note).
const HEADER_SCAN: usize = 12;

/// What the owner chose in the browser. Every field may be left out.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Options {
    /// A known format's id; otherwise detected.
    pub format: Option<String>,
    /// Column index per field id (`time`, `symbol`, …): the mapping step. With it, `format` only sets how
    /// rows are read (fills, fee sign); without a format the generic reading is used.
    pub mapping: Option<BTreeMap<String, usize>>,
    /// 0-based index of the header row among the file's rows (non-empty rows for XLSX).
    pub header_row: Option<usize>,
    /// Minutes east of UTC for times written without a zone; default: the zone in the time column's header,
    /// else UTC.
    pub tz_offset_min: Option<i32>,
    /// `dmy` or `mdy` for dates like 03/04/2024 (default: decided by the values, else `mdy`).
    pub date_order: Option<String>,
    /// Coins per contract, by symbol as written in the file (for exports in contracts).
    pub multipliers: BTreeMap<String, f64>,
}

/// One imported row.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Record {
    Fill(HistFill),
    Income(HistIncome),
}

/// Why a row was not read. `code` is for the browser's own words; `message` is English.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RowError {
    /// Row number in the file (1-based, as a spreadsheet shows it).
    pub line: u64,
    pub field: Option<&'static str>,
    pub code: &'static str,
    pub value: String,
    pub message: String,
}

/// A preview row.
#[derive(Debug, Clone, Serialize)]
pub struct PreviewRow {
    pub line: u64,
    pub cells: Vec<String>,
    pub record: Option<Record>,
    pub error: Option<RowError>,
    /// The row is valid but not imported (an income type that is not funding, a total line).
    pub skipped: Option<&'static str>,
}

/// Everything read from a file.
#[derive(Debug, Default)]
pub struct Parsed {
    pub kind: &'static str,
    pub format: Option<&'static Format>,
    pub header_row: usize,
    pub header: Vec<String>,
    pub mapping: Mapping,
    pub tz_offset_min: i32,
    /// The first rows, for the preview.
    pub preview: Vec<PreviewRow>,
    /// Data rows read (valid, skipped and wrong).
    pub rows: usize,
    pub records: Vec<(u64, Record)>,
    pub errors: Vec<RowError>,
    pub error_count: usize,
    pub skipped: usize,
    /// Symbols as written, with a row count (for the contract-size step).
    pub symbols: BTreeMap<String, usize>,
    /// Fee currencies that could not be turned into USD (fees counted as 0).
    pub unpriced_fees: BTreeSet<String>,
    /// Realized PnL was worked out here (FIFO), not read from the file.
    pub computed_realized: bool,
}

/// How much of the file to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    /// Count and check every row, keep the records.
    Full,
    /// Count and check every row, keep only the preview (no records).
    Check,
}

/// Errors kept in full; the rest are only counted.
const MAX_ERRORS_KEPT: usize = 200;
const PREVIEW_ROWS: usize = 20;

fn cells_csv(rec: &csv::ByteRecord) -> Vec<String> {
    rec.iter()
        .map(|c| String::from_utf8_lossy(c).trim().to_string())
        .collect()
}

/// Calls `f(line, cells)` for every row of the file (CSV or XLSX). Empty rows are left out.
pub fn rows(
    bytes: &[u8],
    mut f: impl FnMut(u64, Vec<String>) -> Result<bool>,
) -> Result<&'static str> {
    if bytes.len() > MAX_BYTES {
        bail!("the file is larger than 20 MB");
    }
    if xlsx::is_xlsx(bytes) {
        xlsx::for_each_row(bytes, |n, cells| {
            let cells: Vec<String> = cells.into_iter().map(|c| c.trim().to_string()).collect();
            f(n as u64, cells)
        })?;
        return Ok("xlsx");
    }
    let body = text::utf8(bytes);
    let delim = text::delimiter(&body);
    let mut rd = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delim)
        .from_reader(&body[..]);
    let mut rec = csv::ByteRecord::new();
    loop {
        let more = match rd.read_byte_record(&mut rec) {
            Ok(m) => m,
            Err(e) => bail!("the CSV cannot be read: {e}"),
        };
        if !more {
            break;
        }
        let line = rec.position().map(|p| p.line()).unwrap_or(0);
        let cells = cells_csv(&rec);
        if cells.iter().all(|c| c.is_empty()) {
            continue;
        }
        if !f(line, cells)? {
            break;
        }
    }
    Ok(if delim == b',' { "csv" } else { "csv;" })
}

/// Reads the whole file with the given options.
pub fn parse(bytes: &[u8], opts: &Options, depth: Depth) -> Result<Parsed> {
    let mut out = Parsed::default();
    // Pass 1 over the first rows: the header and the format.
    let mut head: Vec<Vec<String>> = Vec::new();
    rows(bytes, |_, cells| {
        head.push(cells);
        Ok(head.len() < HEADER_SCAN)
    })?;
    let forced = opts.format.as_deref().and_then(formats::by_id);
    let (header_row, format, mapping) = choose(&head, opts, forced)?;
    out.header_row = header_row;
    out.header = head.get(header_row).cloned().unwrap_or_default();
    out.format = format;
    out.mapping = mapping;
    let zone = out
        .mapping
        .get(&Field::Time)
        .or(out.mapping.get(&Field::Date))
        .and_then(|&i| out.header.get(i))
        .and_then(|h| formats::header_zone(h));
    out.tz_offset_min = opts
        .tz_offset_min
        .or(zone)
        .unwrap_or(0)
        .clamp(-14 * 60, 14 * 60);
    let fmt = format.unwrap_or_else(|| formats::by_id("generic").expect("generic format"));
    let has_realized = out.mapping.contains_key(&Field::Realized);
    let reader = RowReader {
        fmt,
        m: &out.mapping,
        tz: out.tz_offset_min,
        dmy: dmy_order(opts, &head, header_row, &out.mapping),
        multipliers: &opts.multipliers,
        decimal_comma: false,
    };
    // Pass 2: every data row.
    let mut idx = 0usize;
    let mut fills_seen = 0usize;
    let mut too_many = false;
    let mut unpriced = BTreeSet::new();
    let mut records: Vec<(u64, Record)> = Vec::new();
    let kind = rows(bytes, |line, cells| {
        let here = idx;
        idx += 1;
        if here <= header_row {
            return Ok(true);
        }
        out.rows += 1;
        if out.rows > MAX_ROWS {
            too_many = true;
            return Ok(false);
        }
        if let Some(&i) = out.mapping.get(&Field::Symbol) {
            if let Some(s) = cells.get(i).filter(|s| !s.is_empty()) {
                *out.symbols.entry(s.clone()).or_default() += 1;
            }
        }
        let r = reader.read(line, &cells, &mut unpriced);
        let (record, error, skipped) = match r {
            Ok(Read::Record(rec)) => (Some(rec), None, None),
            Ok(Read::Skip(why)) => (None, None, Some(why)),
            Err(e) => (None, Some(e), None),
        };
        if out.preview.len() < PREVIEW_ROWS {
            out.preview.push(PreviewRow {
                line,
                cells: cells.clone(),
                record: record.clone(),
                error: error.clone(),
                skipped,
            });
        }
        if let Some(e) = error {
            out.error_count += 1;
            if out.errors.len() < MAX_ERRORS_KEPT {
                out.errors.push(e);
            }
        }
        if skipped.is_some() {
            out.skipped += 1;
        }
        if let Some(rec) = record {
            if matches!(rec, Record::Fill(_)) {
                fills_seen += 1;
            }
            if depth == Depth::Full || !has_realized {
                records.push((line, rec));
            }
        }
        Ok(true)
    })?;
    if too_many {
        bail!("the file has more than {MAX_ROWS} rows; split it and import the parts");
    }
    out.kind = kind;
    out.unpriced_fees = unpriced;
    // Without a realized PnL column, closes are priced against opens first in, first out (per instrument and
    // position side), within the file.
    if !has_realized && fills_seen > 0 && fmt.rows != RowKind::Native {
        fifo_realized(&mut records);
        out.computed_realized = true;
        // The preview shows the worked-out figure too.
        for p in &mut out.preview {
            if let Some(Record::Fill(pf)) = &mut p.record {
                if let Some((_, Record::Fill(f))) = records.iter().find(|(l, _)| *l == p.line) {
                    pf.realized = f.realized;
                }
            }
        }
    }
    if depth == Depth::Full {
        out.records = records;
    }
    Ok(out)
}

/// The header row, format and mapping: as chosen by the owner, else detected.
fn choose(
    head: &[Vec<String>],
    opts: &Options,
    forced: Option<&'static Format>,
) -> Result<(usize, Option<&'static Format>, Mapping)> {
    if let Some(m) = &opts.mapping {
        let mut mapping = Mapping::new();
        for (k, v) in m {
            let Some(f) = Field::from_id(k) else {
                bail!("unknown field {k}");
            };
            mapping.insert(f, *v);
        }
        let row = opts.header_row.unwrap_or(0);
        return Ok((row, forced.or(formats::by_id("generic")), mapping));
    }
    let rows: Vec<usize> = match opts.header_row {
        Some(r) => vec![r],
        None => (0..head.len()).collect(),
    };
    let mut best: Option<(usize, &'static Format, Mapping, usize)> = None;
    for r in rows {
        let Some(h) = head.get(r) else { continue };
        let found = match forced {
            Some(f) => {
                let m = formats::map_header(f, h);
                formats::complete(f, &m).then(|| (f, m.clone(), m.len()))
            }
            None => formats::detect(h),
        };
        if let Some((f, m, score)) = found {
            if best.as_ref().is_none_or(|b| score > b.3) {
                best = Some((r, f, m, score));
            }
        }
    }
    Ok(match best {
        Some((r, f, m, _)) => (r, Some(f), m),
        // Unknown: the browser asks for a mapping. The likeliest header is the first row with the most cells.
        None => {
            let r = opts.header_row.unwrap_or_else(|| {
                head.iter()
                    .enumerate()
                    .max_by_key(|(i, h)| {
                        (h.iter().filter(|c| !c.is_empty()).count(), usize::MAX - i)
                    })
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            });
            (r, None, Mapping::new())
        }
    })
}

/// Day before month? From the option, else from values over 12 in the first or second date part.
fn dmy_order(opts: &Options, head: &[Vec<String>], header_row: usize, m: &Mapping) -> bool {
    match opts.date_order.as_deref() {
        Some("dmy") => return true,
        Some("mdy") => return false,
        _ => {}
    }
    let Some(&col) = m.get(&Field::Time).or(m.get(&Field::Date)) else {
        return false;
    };
    for row in head.iter().skip(header_row + 1) {
        let Some(v) = row.get(col) else { continue };
        let nums: Vec<u32> = v
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .take(3)
            .filter_map(|s| s.parse().ok())
            .collect();
        if nums.len() == 3 && nums[2] >= 1000 {
            if nums[0] > 12 {
                return true;
            }
            if nums[1] > 12 {
                return false;
            }
        }
    }
    false
}

enum Read {
    Record(Record),
    Skip(&'static str),
}

struct RowReader<'a> {
    fmt: &'static Format,
    m: &'a Mapping,
    tz: i32,
    dmy: bool,
    multipliers: &'a BTreeMap<String, f64>,
    decimal_comma: bool,
}

fn err(
    line: u64,
    field: Field,
    code: &'static str,
    value: &str,
    message: impl Into<String>,
) -> RowError {
    RowError {
        line,
        field: Some(field.id()),
        code,
        value: value.chars().take(80).collect(),
        message: message.into(),
    }
}

/// Stablecoins counted as US dollars.
const USD: &[&str] = &[
    "USD", "USDT", "USDC", "BUSD", "FDUSD", "TUSD", "DAI", "USDE",
];

impl RowReader<'_> {
    fn cell<'c>(&self, cells: &'c [String], f: Field) -> Option<&'c str> {
        self.m
            .get(&f)
            .and_then(|&i| cells.get(i))
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty() && *s != "--" && *s != "-")
    }

    fn time(&self, line: u64, cells: &[String]) -> Result<i64, RowError> {
        let (field, raw) = match (self.cell(cells, Field::Time), self.cell(cells, Field::Date)) {
            (Some(t), _) => (Field::Time, t.to_string()),
            (None, Some(d)) => (
                Field::Date,
                match self.cell(cells, Field::Clock) {
                    Some(c) => format!("{d} {c}"),
                    None => d.to_string(),
                },
            ),
            _ => return Err(err(line, Field::Time, "missing", "", "no time")),
        };
        parse_time(&raw, self.tz, self.dmy).ok_or_else(|| {
            err(
                line,
                field,
                "bad_time",
                &raw,
                format!("cannot read the time {raw:?}"),
            )
        })
    }

    fn number(
        &self,
        line: u64,
        cells: &[String],
        f: Field,
    ) -> Result<Option<(f64, String)>, RowError> {
        let Some(raw) = self.cell(cells, f) else {
            return Ok(None);
        };
        match parse_number(raw, self.decimal_comma) {
            Some(v) => Ok(Some(v)),
            None => Err(err(
                line,
                f,
                "bad_number",
                raw,
                format!("{raw:?} is not a number"),
            )),
        }
    }

    fn read(
        &self,
        line: u64,
        cells: &[String],
        unpriced: &mut BTreeSet<String>,
    ) -> Result<Read, RowError> {
        let native_kind = match self.fmt.rows {
            RowKind::Native => Some(
                self.cell(cells, Field::Kind)
                    .ok_or_else(|| err(line, Field::Kind, "missing", "", "no row type"))?
                    .to_ascii_lowercase(),
            ),
            _ => None,
        };
        let income = match (&self.fmt.rows, native_kind.as_deref()) {
            (RowKind::Income, _) => true,
            (RowKind::Native, Some(k)) if k == sealpilot_plugin_io_common::native::FILL => false,
            (RowKind::Native, Some(k))
                if sealpilot_plugin_io_common::native::INCOME_KINDS.contains(&k) =>
            {
                true
            }
            (RowKind::Native, Some(k)) => {
                return Err(err(
                    line,
                    Field::Kind,
                    "bad_type",
                    k,
                    format!("unknown row type {k:?}"),
                ))
            }
            _ => false,
        };
        let ts = self.time(line, cells)?;
        if income {
            return self.income(line, cells, ts, native_kind.as_deref());
        }
        let symbol = self
            .cell(cells, Field::Symbol)
            .ok_or_else(|| err(line, Field::Symbol, "missing", "", "no symbol"))?;
        let inst = inst_of(symbol);
        let (mut qty, unit) = self
            .number(line, cells, Field::Qty)?
            .ok_or_else(|| err(line, Field::Qty, "missing", "", "no quantity"))?;
        let (px, _) = self
            .number(line, cells, Field::Price)?
            .ok_or_else(|| err(line, Field::Price, "missing", "", "no price"))?;
        if px.is_nan() || px <= 0.0 {
            return Err(err(
                line,
                Field::Price,
                "bad_price",
                &px.to_string(),
                "the price must be above zero",
            ));
        }
        let unit = self
            .cell(cells, Field::QtyUnit)
            .map(|s| s.to_string())
            .unwrap_or(unit);
        let side_raw = self.cell(cells, Field::Side);
        let (side, mut pos_side) = match side_raw {
            Some(s) => parse_side(s).ok_or_else(|| {
                err(
                    line,
                    Field::Side,
                    "bad_side",
                    s,
                    format!("{s:?} is neither buy nor sell"),
                )
            })?,
            // A signed size (Gate): negative sells.
            None if qty != 0.0 => (
                if qty < 0.0 { Side::Sell } else { Side::Buy },
                PosSide::Both,
            ),
            None => return Err(err(line, Field::Side, "missing", "", "no side")),
        };
        if let Some(p) = self.cell(cells, Field::PosSide) {
            match p.to_ascii_lowercase().as_str() {
                "long" | "多" | "多头" => pos_side = PosSide::Long,
                "short" | "空" | "空头" => pos_side = PosSide::Short,
                _ => {}
            }
        }
        qty = qty.abs();
        // Contracts: the owner's contract size for this symbol, else refuse (coins cannot be guessed).
        let unit_l = unit.to_ascii_lowercase();
        let in_contracts = unit_l.starts_with("cont") || unit.contains('张');
        if let Some(mult) = self.multipliers.get(symbol).filter(|m| **m > 0.0) {
            qty *= mult;
        } else if in_contracts {
            return Err(err(
                line,
                Field::Qty,
                "contracts",
                &unit,
                "the quantity is in contracts: give the contract size for this symbol",
            ));
        }
        if qty.is_nan() || qty <= 0.0 {
            return Err(err(
                line,
                Field::Qty,
                "bad_qty",
                &qty.to_string(),
                "the quantity must be above zero",
            ));
        }
        let fee = match self.number(line, cells, Field::Fee)? {
            None => 0.0,
            Some((v, fee_unit)) => {
                let ccy = self
                    .cell(cells, Field::FeeCcy)
                    .map(|s| s.to_ascii_uppercase())
                    .unwrap_or_else(|| fee_unit.to_ascii_uppercase());
                let signed = if self.fmt.fee_signed { v } else { -v.abs() };
                let base = sealpilot_core::trips::base_of(&inst).to_ascii_uppercase();
                if ccy.is_empty() || USD.contains(&ccy.as_str()) {
                    signed
                } else if ccy == base {
                    signed * px
                } else {
                    unpriced.insert(ccy);
                    0.0
                }
            }
        };
        let realized = self
            .number(line, cells, Field::Realized)?
            .map(|v| v.0)
            .unwrap_or(0.0);
        let maker = self
            .cell(cells, Field::Role)
            .map(|r| {
                let r = r.to_ascii_lowercase();
                r.contains("maker") || r == "true" || r == "1" || r == "m" || r.contains("挂单")
            })
            .unwrap_or(false);
        let order_id = self
            .cell(cells, Field::OrderId)
            .unwrap_or_default()
            .to_string();
        let trade_id = self
            .cell(cells, Field::TradeId)
            .unwrap_or_default()
            .to_string();
        Ok(Read::Record(Record::Fill(HistFill {
            inst,
            ts,
            side,
            pos_side,
            px,
            qty,
            fee,
            realized,
            maker,
            trade_id,
            order_id,
        })))
    }

    fn income(
        &self,
        line: u64,
        cells: &[String],
        ts: i64,
        native: Option<&str>,
    ) -> Result<Read, RowError> {
        let kind = match native {
            Some("funding") => IncomeKind::Funding,
            Some("liquidation_fee") => IncomeKind::LiquidationFee,
            Some(_) => IncomeKind::Other,
            None => {
                let raw = self.cell(cells, Field::Kind).unwrap_or_default();
                let k = raw.to_ascii_lowercase().replace([' ', '-'], "_");
                if k.contains("funding") || raw.contains("资金费") {
                    IncomeKind::Funding
                } else if k.contains("insurance_clear")
                    || k.contains("liquidation")
                    || raw.contains("强平")
                {
                    IncomeKind::LiquidationFee
                } else {
                    // Realized PnL, commission and transfer rows are in the fills already, or not trading.
                    return Ok(Read::Skip("income_type"));
                }
            }
        };
        let field = Field::Amount;
        let (amount, unit) = self
            .number(line, cells, field)?
            .ok_or_else(|| err(line, field, "missing", "", "no amount"))?;
        let asset = self
            .cell(cells, Field::Asset)
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| unit.to_ascii_uppercase());
        if !asset.is_empty() && !USD.contains(&asset.as_str()) {
            return Err(err(
                line,
                Field::Asset,
                "not_usd",
                &asset,
                format!("income in {asset} cannot be counted in USD"),
            ));
        }
        let inst = self
            .cell(cells, Field::Symbol)
            .map(inst_of)
            .unwrap_or_default();
        Ok(Read::Record(Record::Income(HistIncome {
            ts,
            kind,
            inst,
            amount,
            tx_id: self
                .cell(cells, Field::TradeId)
                .unwrap_or_default()
                .to_string(),
        })))
    }
}

/// A symbol as stored: upper case, `/` and spaces as `-` (`btc/usdt` → `BTC-USDT`).
pub fn inst_of(s: &str) -> String {
    s.trim()
        .to_ascii_uppercase()
        .replace(['/', ' '], "-")
        .trim_matches('-')
        .to_string()
}

/// Buy or sell, and the position side when the text says open or close.
pub fn parse_side(s: &str) -> Option<(Side, PosSide)> {
    let l = s.trim().to_lowercase().replace(['_', '-'], " ");
    let l = l.split_whitespace().collect::<Vec<_>>().join(" ");
    let both = PosSide::Both;
    Some(match l.as_str() {
        "buy" | "b" | "bid" | "long" | "bot" | "bought" | "买" | "买入" | "做多"
        | "buy to open" | "buy to cover" => (Side::Buy, both),
        "sell" | "s" | "ask" | "short" | "sld" | "sold" | "卖" | "卖出" | "做空"
        | "sell to close" | "sell short" | "sell to open" => (Side::Sell, both),
        "open long" | "开多" | "buy open long" | "买入开多" | "open long position" => {
            (Side::Buy, PosSide::Long)
        }
        "close long" | "平多" | "sell close long" | "卖出平多" | "close long position" => {
            (Side::Sell, PosSide::Long)
        }
        "open short" | "开空" | "sell open short" | "卖出开空" | "open short position" => {
            (Side::Sell, PosSide::Short)
        }
        "close short" | "平空" | "buy close short" | "买入平空" | "close short position" => {
            (Side::Buy, PosSide::Short)
        }
        _ => {
            // "Buy(Open)", "Sell / Close"…
            if l.starts_with("buy") || l.starts_with("买") {
                (Side::Buy, both)
            } else if l.starts_with("sell") || l.starts_with("卖") {
                (Side::Sell, both)
            } else {
                return None;
            }
        }
    })
}

/// A number as exports write it: thousands separators, a currency or unit after it (`0.5BTC`, `12 USDT`),
/// `(12.5)` or a Unicode minus for negatives, `1.234,5` with a decimal comma. Returns the value and the unit.
pub fn parse_number(raw: &str, decimal_comma: bool) -> Option<(f64, String)> {
    let s = raw
        .trim()
        .replace('\u{2212}', "-")
        .replace(['$', '¥', '€', '\u{a0}', ' ', '+'], "");
    let (neg_paren, s) = match s.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
        Some(inner) => (true, inner.to_string()),
        None => (false, s),
    };
    // Split the number from a unit suffix: digits, separators, a leading minus and an exponent.
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut end = s.len();
    for (k, &(i, c)) in chars.iter().enumerate() {
        let ok = c.is_ascii_digit()
            || c == '.'
            || c == ','
            || (k == 0 && c == '-')
            || ((c == 'e' || c == 'E')
                && k > 0
                && chars[k - 1].1.is_ascii_digit()
                && chars.get(k + 1).is_some_and(|n| {
                    n.1.is_ascii_digit()
                        || (n.1 == '-' && chars.get(k + 2).is_some_and(|m| m.1.is_ascii_digit()))
                }))
            || (c == '-' && k > 0 && matches!(chars[k - 1].1, 'e' | 'E'));
        if !ok {
            end = i;
            break;
        }
    }
    let (num, unit) = s.split_at(end);
    if num.is_empty() || num == "-" {
        return None;
    }
    let num = if decimal_comma {
        num.replace('.', "").replace(',', ".")
    } else if num.contains(',') && num.contains('.') {
        if num.rfind(',') > num.rfind('.') {
            num.replace('.', "").replace(',', ".")
        } else {
            num.replace(',', "")
        }
    } else if let Some((a, b)) = num.split_once(',') {
        // One comma: thousands if three digits follow, else a decimal comma.
        if b.len() == 3 && !b.contains(',') && !a.is_empty() || num.matches(',').count() > 1 {
            num.replace(',', "")
        } else {
            format!("{a}.{b}")
        }
    } else {
        num.to_string()
    };
    let v: f64 = num.parse().ok()?;
    if !v.is_finite() {
        return None;
    }
    Some((if neg_paren { -v } else { v }, unit.trim().to_string()))
}

/// Days since 1970-01-01 of a civil date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        _ => 28,
    }
}

/// A trailing zone: `Z`, `UTC`, `GMT`, `UTC+8`, `+08:00`, `+0800`, `(UTC+8)`. Returns the rest and the offset.
fn strip_zone(s: &str) -> (String, Option<i32>) {
    let mut t = s.trim().trim_end_matches(')').trim_end().to_string();
    if let Some(i) = t.rfind('(') {
        if t[i..].to_lowercase().contains("utc") || t[i..].to_lowercase().contains("gmt") {
            let zone = formats::header_zone(&t[i..]);
            t.truncate(i);
            return (t.trim().to_string(), zone);
        }
    }
    let lower = t.to_lowercase();
    for tag in ["utc", "gmt"] {
        if let Some(i) = lower.rfind(tag) {
            let zone = formats::header_zone(&t[i..]);
            if zone.is_some() {
                return (t[..i].trim().to_string(), zone);
            }
        }
    }
    if let Some(stripped) = t.strip_suffix(['Z', 'z']) {
        if stripped.ends_with(|c: char| c.is_ascii_digit()) {
            return (stripped.to_string(), Some(0));
        }
    }
    // ±HH:MM or ±HHMM after a time (the last '+' or '-' with digits only after it, past the date part).
    if let Some(i) = t.rfind(['+', '-']) {
        let tail = &t[i + 1..];
        let colon = t[..i].contains(':');
        if colon && !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit() || c == ':') {
            let digits: String = tail.chars().filter(|c| c.is_ascii_digit()).collect();
            if digits.len() == 4 || digits.len() == 2 {
                let h: i32 = digits[..2].parse().unwrap_or(0);
                let m: i32 = if digits.len() == 4 {
                    digits[2..].parse().unwrap_or(0)
                } else {
                    0
                };
                let sign = if t[i..].starts_with('-') { -1 } else { 1 };
                return (t[..i].trim().to_string(), Some(sign * (h * 60 + m)));
            }
        }
    }
    (t, None)
}

/// A time as exports write it, in ms UTC. Times without a zone are `tz` minutes east of UTC. Accepted: epoch
/// seconds or milliseconds, spreadsheet serial dates, `Y-M-D H:M[:S[.f]]` with `-` `/` `.` or 年月日, ISO
/// with `T` and a zone, `D/M/Y` or `M/D/Y` (by `dmy`), with optional AM/PM.
pub fn parse_time(raw: &str, tz: i32, dmy: bool) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<f64>() {
        if n >= 1e11 {
            return Some(n as i64);
        }
        if n >= 1e8 {
            return Some((n * 1000.0) as i64);
        }
        if (20_000.0..100_000.0).contains(&n) {
            // Days since 1899-12-30, local time.
            let ms = ((n - 25_569.0) * 86_400_000.0).round() as i64;
            return Some(ms - tz as i64 * 60_000);
        }
        return None;
    }
    let (rest, zone) = strip_zone(s);
    let lower = rest.to_lowercase();
    let (rest, pm, am) = if let Some(x) = lower.strip_suffix("pm") {
        (x.trim().to_string(), true, false)
    } else if let Some(x) = lower.strip_suffix("am") {
        (x.trim().to_string(), false, true)
    } else {
        (lower, false, false)
    };
    let mut groups: Vec<&str> = Vec::new();
    let mut seps: Vec<char> = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in rest.char_indices() {
        if c.is_ascii_digit() {
            if start.is_none() {
                start = Some(i);
            }
        } else {
            if let Some(st) = start.take() {
                groups.push(&rest[st..i]);
            }
            seps.push(c);
        }
    }
    if let Some(st) = start {
        groups.push(&rest[st..]);
    }
    if groups.len() < 3 {
        return None;
    }
    let num = |g: &str| g.parse::<i64>().ok();
    let (y, mo, d) = if groups[0].len() == 4 {
        (num(groups[0])?, num(groups[1])?, num(groups[2])?)
    } else if groups[2].len() == 4 {
        let (a, b) = (num(groups[0])?, num(groups[1])?);
        if dmy {
            (num(groups[2])?, b, a)
        } else {
            (num(groups[2])?, a, b)
        }
    } else {
        return None;
    };
    if !(1970..=2100).contains(&y) || !(1..=12).contains(&mo) || d < 1 || d > days_in_month(y, mo) {
        return None;
    }
    let mut h = groups.get(3).and_then(|g| num(g)).unwrap_or(0);
    let mi = groups.get(4).and_then(|g| num(g)).unwrap_or(0);
    let sec = groups.get(5).and_then(|g| num(g)).unwrap_or(0);
    let frac_ms = groups
        .get(6)
        .map(|g| {
            let g3: String = g.chars().chain("000".chars()).take(3).collect();
            g3.parse::<i64>().unwrap_or(0)
        })
        .unwrap_or(0);
    if pm && h < 12 {
        h += 12;
    }
    if am && h == 12 {
        h = 0;
    }
    if h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let local =
        days_from_civil(y, mo, d) * 86_400_000 + h * 3_600_000 + mi * 60_000 + sec * 1000 + frac_ms;
    Some(local - zone.unwrap_or(tz) as i64 * 60_000)
}

/// Fills a realized PnL into closing fills, first in, first out, per instrument and position side, in time
/// order (one-way positions flip through zero). Linear (USD-margined) contracts.
pub fn fifo_realized(records: &mut [(u64, Record)]) {
    use std::collections::{HashMap, VecDeque};
    let mut order: Vec<usize> = (0..records.len()).collect();
    order.sort_by_key(|&i| match &records[i].1 {
        Record::Fill(f) => (f.ts, records[i].0),
        Record::Income(x) => (x.ts, records[i].0),
    });
    // Open lots: signed quantity (long > 0) and price.
    let mut lots: HashMap<(String, u8), VecDeque<(f64, f64)>> = HashMap::new();
    for i in order {
        let Record::Fill(f) = &mut records[i].1 else {
            continue;
        };
        let side_key = match f.pos_side {
            PosSide::Both => 0,
            PosSide::Long => 1,
            PosSide::Short => 2,
        };
        let q = lots.entry((f.inst.clone(), side_key)).or_default();
        let signed = if f.side == Side::Buy { f.qty } else { -f.qty };
        let mut left = signed;
        let mut pnl = 0.0;
        while left.abs() > 1e-12 {
            match q.front_mut() {
                Some((lq, lp)) if (*lq > 0.0) != (left > 0.0) => {
                    let take = lq.abs().min(left.abs());
                    // Closing a long by selling: (exit − entry) × qty; a short: (entry − exit) × qty.
                    pnl += if *lq > 0.0 {
                        (f.px - *lp) * take
                    } else {
                        (*lp - f.px) * take
                    };
                    *lq -= lq.signum() * take;
                    left -= left.signum() * take;
                    if lq.abs() <= 1e-12 {
                        q.pop_front();
                    }
                }
                _ => {
                    q.push_back((left, f.px));
                    left = 0.0;
                }
            }
        }
        f.realized = pnl;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        let t = |s: &str| parse_time(s, 0, false);
        let base = 1_704_164_645_000; // 2024-01-02 03:04:05 UTC
        assert_eq!(t("2024-01-02 03:04:05"), Some(base));
        assert_eq!(t("2024/01/02 03:04:05"), Some(base));
        assert_eq!(t("2024-01-02T03:04:05Z"), Some(base));
        assert_eq!(t("2024-01-02T11:04:05+08:00"), Some(base));
        assert_eq!(t("2024-01-02 11:04:05 UTC+8"), Some(base));
        assert_eq!(t("2024-01-02 11:04:05(UTC+8)"), Some(base));
        assert_eq!(t("2024-01-02 03:04:05.250"), Some(base + 250));
        assert_eq!(t("01/02/2024 03:04:05"), Some(base));
        assert_eq!(parse_time("02/01/2024 03:04:05", 0, true), Some(base));
        assert_eq!(t("1/2/2024 3:04:05 AM"), Some(base));
        assert_eq!(t("1/2/2024 3:04:05 PM"), Some(base + 12 * 3_600_000));
        assert_eq!(t("2024年1月2日 03:04:05"), Some(base));
        assert_eq!(t("1704164645"), Some(base));
        assert_eq!(t("1704164645000"), Some(base));
        assert_eq!(parse_time("2024-01-02 11:04:05", 480, false), Some(base));
        // 2024-01-02 03:04:05 as a spreadsheet serial date.
        assert_eq!(t("45293.12783564815"), Some(base));
        assert_eq!(t("2024-02-30 00:00:00"), None);
        assert_eq!(t("yesterday"), None);
        assert_eq!(t("2024-01-02T03:04:05-0500"), Some(base + 5 * 3_600_000));
    }

    #[test]
    fn numbers() {
        let n = |s: &str| parse_number(s, false).map(|x| x.0);
        assert_eq!(n("1,234.5"), Some(1234.5));
        assert_eq!(n("1.234,5"), Some(1234.5));
        assert_eq!(n("0,5"), Some(0.5));
        assert_eq!(n("1,234"), Some(1234.0));
        assert_eq!(n("(12.5)"), Some(-12.5));
        assert_eq!(n("\u{2212}3"), Some(-3.0));
        assert_eq!(n("1.5e-3"), Some(0.0015));
        assert_eq!(n("$1,000"), Some(1000.0));
        assert_eq!(n("abc"), None);
        assert_eq!(parse_number("0.5BTC", false), Some((0.5, "BTC".into())));
        assert_eq!(
            parse_number("0.0012 BNB", false),
            Some((0.0012, "BNB".into()))
        );
        assert_eq!(
            parse_number("-12.3USDT", false),
            Some((-12.3, "USDT".into()))
        );
        assert_eq!(parse_number("3 Cont", false), Some((3.0, "Cont".into())));
        assert_eq!(parse_number("1,5", true).map(|x| x.0), Some(1.5));
    }

    #[test]
    fn sides() {
        assert_eq!(parse_side("BUY"), Some((Side::Buy, PosSide::Both)));
        assert_eq!(parse_side("Open Long"), Some((Side::Buy, PosSide::Long)));
        assert_eq!(parse_side("close_short"), Some((Side::Buy, PosSide::Short)));
        assert_eq!(parse_side("平多"), Some((Side::Sell, PosSide::Long)));
        assert_eq!(parse_side("Sell(Close)"), Some((Side::Sell, PosSide::Both)));
        assert_eq!(parse_side("hold"), None);
    }

    fn fill(ts: i64, side: Side, qty: f64, px: f64) -> (u64, Record) {
        (
            ts as u64,
            Record::Fill(HistFill {
                inst: "BTCUSDT".into(),
                ts,
                side,
                pos_side: PosSide::Both,
                px,
                qty,
                fee: 0.0,
                realized: 0.0,
                maker: false,
                trade_id: String::new(),
                order_id: String::new(),
            }),
        )
    }

    #[test]
    fn fifo_closes_oldest_lots_first_and_flips() {
        let mut r = vec![
            fill(1, Side::Buy, 1.0, 100.0),
            fill(2, Side::Buy, 1.0, 110.0),
            fill(3, Side::Sell, 1.5, 120.0),
            // Closes the last 0.5 (bought at 110) and opens a 0.5 short at 130.
            fill(4, Side::Sell, 1.0, 130.0),
            fill(5, Side::Buy, 0.5, 100.0),
        ];
        fifo_realized(&mut r);
        let pnl: Vec<f64> = r
            .iter()
            .map(|x| match &x.1 {
                Record::Fill(f) => f.realized,
                _ => 0.0,
            })
            .collect();
        assert_eq!(pnl, vec![0.0, 0.0, 20.0 + 5.0, 10.0, 15.0]);
    }
}
