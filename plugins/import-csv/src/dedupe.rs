//! Which imported rows are new.
//!
//! A fill is the same as a stored one when it has the same instrument and exchange trade id, or, failing that,
//! the same content: time to the second, instrument (letters and digits only), side, quantity and price. A row
//! without an id gets an id made from that content and from how many identical rows came before it in the file
//! (`h:` + 16 hex digits), so two real fills that look alike stay two rows, and importing the file again gives
//! the same ids and adds nothing. Income rows work the same way (time to the second, instrument, kind, amount).

use std::collections::{HashMap, HashSet};

use sealpilot_kernel::events::Side;
use sealpilot_kernel::exchange::{HistFill, HistIncome, IncomeKind};
use sha2::{Digest, Sha256};

use crate::parse::Record;
use sealpilot_plugin_io_common::num_text;

/// What to store.
#[derive(Debug, Default)]
pub struct Plan {
    pub fills: Vec<HistFill>,
    pub income: Vec<HistIncome>,
    /// Rows already stored (or repeated in the file with the same id).
    pub duplicates: usize,
}

fn inst_key(inst: &str) -> String {
    inst.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn round8(x: f64) -> String {
    num_text((x * 1e8).round() / 1e8)
}

fn digest(s: &str) -> String {
    let h = Sha256::digest(s.as_bytes());
    hex::encode(&h[..8])
}

/// The content key of a fill.
pub fn fill_key(f: &HistFill) -> String {
    format!(
        "{}|{}|{}|{}|{}",
        f.ts.div_euclid(1000),
        inst_key(&f.inst),
        if f.side == Side::Buy { "buy" } else { "sell" },
        round8(f.qty),
        round8(f.px)
    )
}

/// The content key of an income row.
pub fn income_key(i: &HistIncome) -> String {
    let kind = match i.kind {
        IncomeKind::Funding => "funding",
        IncomeKind::LiquidationFee => "liquidation_fee",
        IncomeKind::Other => "other",
    };
    format!(
        "{}|{}|{}|{}",
        i.ts.div_euclid(1000),
        inst_key(&i.inst),
        kind,
        round8(i.amount)
    )
}

/// The id given to the `nth` row (0-based) with this content key in a file.
pub fn content_id(key: &str, nth: usize) -> String {
    format!("h:{}", digest(&format!("{key}|{nth}")))
}

/// Splits imported records into new rows and duplicates of `fills` / `income` already stored.
pub fn plan(records: Vec<Record>, fills: &[HistFill], income: &[HistIncome]) -> Plan {
    let mut out = Plan::default();
    let mut ids: HashSet<(String, String)> = fills
        .iter()
        .map(|f| (f.inst.clone(), f.trade_id.clone()))
        .collect();
    let mut content: HashMap<String, usize> = HashMap::new();
    for f in fills {
        *content.entry(fill_key(f)).or_default() += 1;
    }
    let income_kind = |k: IncomeKind| match k {
        IncomeKind::Funding => 0u8,
        IncomeKind::LiquidationFee => 1,
        IncomeKind::Other => 2,
    };
    let mut income_ids: HashSet<(u8, String, String)> = income
        .iter()
        .map(|i| (income_kind(i.kind), i.inst.clone(), i.tx_id.clone()))
        .collect();
    let mut income_content: HashMap<String, usize> = HashMap::new();
    for i in income {
        *income_content.entry(income_key(i)).or_default() += 1;
    }
    // How many rows with each content key the file has had so far.
    let mut seen: HashMap<String, usize> = HashMap::new();
    for r in records {
        match r {
            Record::Fill(mut f) => {
                let key = fill_key(&f);
                let nth = {
                    let n = seen.entry(format!("f|{key}")).or_default();
                    *n += 1;
                    *n - 1
                };
                if f.trade_id.is_empty() {
                    f.trade_id = content_id(&key, nth);
                }
                if ids.contains(&(f.inst.clone(), f.trade_id.clone())) {
                    out.duplicates += 1;
                    continue;
                }
                // Stored under another id (from the API, say): the same content counts once per stored row.
                if let Some(n) = content.get_mut(&key).filter(|n| **n > 0) {
                    *n -= 1;
                    out.duplicates += 1;
                    continue;
                }
                ids.insert((f.inst.clone(), f.trade_id.clone()));
                out.fills.push(f);
            }
            Record::Income(mut i) => {
                let key = income_key(&i);
                let nth = {
                    let n = seen.entry(format!("i|{key}")).or_default();
                    *n += 1;
                    *n - 1
                };
                if i.tx_id.is_empty() {
                    i.tx_id = content_id(&key, nth);
                }
                let id = (income_kind(i.kind), i.inst.clone(), i.tx_id.clone());
                if income_ids.contains(&id) {
                    out.duplicates += 1;
                    continue;
                }
                if let Some(n) = income_content.get_mut(&key).filter(|n| **n > 0) {
                    *n -= 1;
                    out.duplicates += 1;
                    continue;
                }
                income_ids.insert(id);
                out.income.push(i);
            }
        }
    }
    out
}
