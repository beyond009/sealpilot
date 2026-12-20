//! Shared by `import.csv` and `export.reports`:
//!
//! - [`xml`]: a small pull parser, enough for the parts of an XLSX file (no DTDs, no namespaces beyond prefixes);
//! - [`xlsx`]: reads the first sheet of a workbook row by row (never as a whole), and writes workbooks;
//! - [`text`]: turns uploaded bytes into text (UTF-8 or UTF-16 with a BOM) and finds a CSV file's delimiter;
//! - [`native`]: the column layout of SealPilot's own fills file, which `export.reports` writes and `import.csv`
//!   reads back without a mapping step.
//!
//! No dependency beyond `zip`: the release binary's size is watched (docs/binary-size.md).

pub mod native;
pub mod text;
pub mod xlsx;
pub mod xml;

/// One cell value for a writer: a number stays a number in XLSX, text is text.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Text(String),
    Num(f64),
    Empty,
}

impl Cell {
    pub fn text(s: impl Into<String>) -> Cell {
        Cell::Text(s.into())
    }

    /// A number, or an empty cell for a missing one.
    pub fn opt(v: Option<f64>) -> Cell {
        v.map(Cell::Num).unwrap_or(Cell::Empty)
    }

    /// The cell as CSV text. Text that a spreadsheet would run as a formula (`=`, `+`, `@`, a tab or a
    /// carriage return first) gets a leading `'`, so opening an export never runs anything.
    pub fn csv(&self) -> String {
        match self {
            Cell::Text(s) => {
                if s.starts_with(['=', '+', '@', '\t', '\r']) {
                    format!("'{s}")
                } else {
                    s.clone()
                }
            }
            Cell::Num(n) => num_text(*n),
            Cell::Empty => String::new(),
        }
    }
}

/// A number as text that reads back to exactly the same value (the shortest such decimal, never an
/// exponent), `-0` written as `0`. Exports must not round: an export imported again gives the same figures.
pub fn num_text(n: f64) -> String {
    if !n.is_finite() {
        return String::new();
    }
    if n == 0.0 {
        return "0".into();
    }
    format!("{n}")
}

/// Writes rows as CSV (RFC 4180 quoting, `\r\n` line ends, a UTF-8 BOM so spreadsheet programs read the text
/// right).
pub fn write_csv<W: std::io::Write>(
    w: &mut W,
    header: &[&str],
    rows: impl IntoIterator<Item = Vec<Cell>>,
) -> std::io::Result<()> {
    w.write_all("\u{feff}".as_bytes())?;
    let line = |cells: Vec<String>| {
        let mut out = String::new();
        for (i, c) in cells.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            if c.contains([',', '"', '\n', '\r']) {
                out.push('"');
                out.push_str(&c.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(c);
            }
        }
        out.push_str("\r\n");
        out
    };
    w.write_all(line(header.iter().map(|h| h.to_string()).collect()).as_bytes())?;
    for r in rows {
        w.write_all(line(r.iter().map(Cell::csv).collect()).as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_short() {
        assert_eq!(num_text(1.5), "1.5");
        assert_eq!(num_text(-0.0), "0");
        assert_eq!(num_text(100.0), "100");
        assert_eq!(num_text(0.000123), "0.000123");
        assert_eq!(num_text(-12.3400), "-12.34");
        let x = 0.1 + 0.2;
        assert_eq!(num_text(x).parse::<f64>().unwrap(), x);
        assert_eq!(num_text(1e-7), "0.0000001");
    }

    #[test]
    fn csv_quotes_and_defuses_formulas() {
        let mut out = Vec::new();
        write_csv(
            &mut out,
            &["a", "b"],
            vec![vec![Cell::text("=1+1"), Cell::text("x,\"y\"")]],
        )
        .unwrap();
        let s = String::from_utf8(out).unwrap();
        assert_eq!(s, "\u{feff}a,b\r\n'=1+1,\"x,\"\"y\"\"\"\r\n");
    }
}
