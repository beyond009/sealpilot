//! Binance USDⓈ-M history files: the async download (zip of CSVs) or a CSV exported from the website.
//! Trade files carry "Trade Id"; transaction (income) files carry "Transaction ID" and "type".

use sealpilot_core::{Fill, Income, IncomeKind, PosSide, Side};
use std::io::Read;

#[derive(Debug, Default)]
pub struct Parsed {
    pub fills: Vec<Fill>,
    /// Income rows with their transaction id.
    pub income: Vec<(Income, String)>,
    pub skipped_files: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("cannot read the file: {0}")]
    Read(String),
}

/// A zip (several CSVs inside) or a single CSV.
pub fn parse_binance_file(name: &str, bytes: &[u8]) -> Result<Parsed, FileError> {
    let mut out = Parsed::default();
    if bytes.starts_with(b"PK") {
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes))
            .map_err(|e| FileError::Read(e.to_string()))?;
        for i in 0..z.len() {
            let mut f = z.by_index(i).map_err(|e| FileError::Read(e.to_string()))?;
            let fname = f
                .name()
                .map_err(|e| FileError::Read(e.to_string()))?
                .to_string();
            if !fname.to_lowercase().ends_with(".csv") {
                continue;
            }
            let mut buf = Vec::new();
            f.read_to_end(&mut buf)
                .map_err(|e| FileError::Read(e.to_string()))?;
            parse_csv(&fname, &buf, &mut out)?;
        }
    } else {
        parse_csv(name, bytes, &mut out)?;
    }
    Ok(out)
}

fn parse_csv(name: &str, bytes: &[u8], out: &mut Parsed) -> Result<(), FileError> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}');
    let mut rd = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(text.as_bytes());
    let headers: Vec<String> = rd
        .headers()
        .map_err(|e| FileError::Read(e.to_string()))?
        .iter()
        .map(|h| h.trim().to_string())
        .collect();
    let col = |names: &[&str]| {
        headers
            .iter()
            .position(|h| names.iter().any(|n| h.eq_ignore_ascii_case(n)))
    };
    let time = col(&["Time(UTC)", "Date(UTC)", "Time", "Date"]);
    if let (Some(trade_id), Some(time)) = (col(&["Trade Id", "TradeId", "Trade ID"]), time) {
        let symbol = col(&["Symbol", "Pair"]);
        let side = col(&["Side"]);
        let pos_side = col(&["Position Side", "PositionSide"]);
        let price = col(&["Price"]);
        let qty = col(&["Quantity", "Qty", "Executed"]);
        let fee = col(&["Fee", "Commission"]);
        let fee_asset = col(&["Fee Coin", "Commission Asset"]);
        let realized = col(&["Realized Profit", "Realized PnL", "RealizedPnl"]);
        let maker = col(&["Maker"]);
        let order_id = col(&["Order Id", "OrderId", "Order ID"]);
        for rec in rd.records() {
            let rec = rec.map_err(|e| FileError::Read(e.to_string()))?;
            let get = |i: Option<usize>| i.and_then(|i| rec.get(i)).unwrap_or("").trim();
            let Some(ts) = parse_time(get(Some(time))) else {
                continue;
            };
            // "0.68 USDT" or "0.68" with a separate coin column.
            let (fee_amt, asset) = {
                let raw = get(fee);
                let mut parts = raw.split_whitespace();
                let amt = parts.next().unwrap_or("0").parse::<f64>().unwrap_or(0.0);
                let a = parts
                    .next()
                    .map(str::to_string)
                    .unwrap_or_else(|| get(fee_asset).to_string());
                (amt, a)
            };
            let stable = asset.is_empty()
                || ["USDT", "USDC", "BUSD", "FDUSD"].contains(&asset.to_uppercase().as_str());
            out.fills.push(Fill {
                inst: get(symbol).to_string(),
                ts,
                side: if get(side).eq_ignore_ascii_case("sell") {
                    Side::Sell
                } else {
                    Side::Buy
                },
                pos_side: match get(pos_side).to_uppercase().as_str() {
                    "LONG" => PosSide::Long,
                    "SHORT" => PosSide::Short,
                    _ => PosSide::Both,
                },
                px: num(get(price)),
                qty: num(get(qty)),
                fee: if stable { -fee_amt.abs() } else { 0.0 },
                realized: num(get(realized)),
                maker: get(maker).eq_ignore_ascii_case("true"),
                trade_id: get(Some(trade_id)).to_string(),
                order_id: get(order_id).to_string(),
            });
        }
        return Ok(());
    }
    if let (Some(kind), Some(time), Some(amount)) =
        (col(&["type", "Type"]), time, col(&["Amount", "Change"]))
    {
        let symbol = col(&["Symbol"]);
        let tx = col(&["Transaction ID", "TransactionId", "Tran Id"]);
        for rec in rd.records() {
            let rec = rec.map_err(|e| FileError::Read(e.to_string()))?;
            let get = |i: Option<usize>| i.and_then(|i| rec.get(i)).unwrap_or("").trim();
            let k = match get(Some(kind)) {
                "FUNDING_FEE" => IncomeKind::Funding,
                "INSURANCE_CLEAR" => IncomeKind::LiquidationFee,
                _ => continue,
            };
            let Some(ts) = parse_time(get(Some(time))) else {
                continue;
            };
            out.income.push((
                Income {
                    ts,
                    kind: k,
                    inst: get(symbol).to_string(),
                    amount: num(get(Some(amount))),
                },
                get(tx).to_string(),
            ));
        }
        return Ok(());
    }
    out.skipped_files.push(name.to_string());
    Ok(())
}

fn num(s: &str) -> f64 {
    s.replace(',', "").parse().unwrap_or(0.0)
}

/// "2024-03-20 15:18:46" (UTC), optionally with milliseconds, or "24-03-20 15:18:46".
pub fn parse_time(s: &str) -> Option<i64> {
    let s = s.trim();
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%y-%m-%d %H:%M:%S",
    ] {
        if let Ok(t) = chrono::NaiveDateTime::parse_from_str(s, fmt) {
            return Some(t.and_utc().timestamp_millis());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRADES: &str = "\u{feff}\"Uid\",\"Time(UTC)\",\"Symbol\",\"Side\",\"Position Side\",\"Price\",\"Quantity\",\"Amount\",\"Fee\",\"Realized Profit\",\"Buyer\",\"Maker\",\"Trade Id\",\"Order Id\"\n\
\"1\",\"2023-10-14 14:56:12\",\"BIGTIMEUSDT\",\"BUY\",\"LONG\",\"0.21130000\",\"603.00000000\",\"127.41\",\"0.06370695 USDT\",\"0E-8\",\"true\",\"false\",\"10454049\",\"97778576\"\n";

    const INCOME: &str =
        "\"Date(UTC)\",\"type\",\"Amount\",\"Asset\",\"Symbol\",\"Transaction ID\"\n\
\"2023-10-14 14:55:09\",\"TRANSFER\",\"993.6\",\"USDT\",,\"1\"\n\
\"2023-10-14 16:00:00\",\"FUNDING_FEE\",\"-0.25\",\"USDT\",\"BIGTIMEUSDT\",\"2\"\n";

    #[test]
    fn trade_file() {
        let p = parse_binance_file("t.csv", TRADES.as_bytes()).unwrap();
        assert_eq!(p.fills.len(), 1);
        let f = &p.fills[0];
        assert_eq!(f.pos_side, PosSide::Long);
        assert!((f.fee + 0.06370695).abs() < 1e-12);
        assert_eq!(f.ts, 1_697_295_372_000);
        assert!(!f.maker);
    }

    #[test]
    fn income_file_keeps_funding_only() {
        let p = parse_binance_file("i.csv", INCOME.as_bytes()).unwrap();
        assert_eq!(p.income.len(), 1);
        assert_eq!(p.income[0].0.kind, IncomeKind::Funding);
        assert_eq!(p.income[0].1, "2");
    }

    #[test]
    fn unknown_file_is_reported() {
        let p = parse_binance_file("x.csv", b"a,b\n1,2\n").unwrap();
        assert_eq!(p.skipped_files, vec!["x.csv"]);
    }
}
