//! XLSX (Office Open XML workbooks): the first sheet read row by row, and a writer.
//!
//! Reading never builds the sheet in memory: [`for_each_row`] hands rows to a callback as the sheet's XML is
//! parsed. Only the shared-string table is held (that is how XLSX stores text). Unzipped sizes are capped, so a
//! small file that inflates to gigabytes is refused.

use std::io::{BufReader, Cursor, Read, Write};

use anyhow::{anyhow, bail, Context, Result};
use zip::write::SimpleFileOptions;

use crate::xml::{attr, escape, local, Event, Reader};
use crate::Cell;

/// Most bytes one part of a workbook may unzip to.
pub const MAX_PART_BYTES: u64 = 512 << 20;
/// Most characters of shared strings held at once.
const MAX_SHARED_CHARS: usize = 128 << 20;

/// Does this look like a ZIP file (an XLSX workbook)?
pub fn is_xlsx(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
}

/// A reader that fails once more than `left` bytes came through.
struct Capped<R> {
    r: R,
    left: u64,
}

impl<R: Read> Read for Capped<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.r.read(buf)?;
        if n as u64 > self.left {
            return Err(std::io::Error::other("a part of the workbook is too large"));
        }
        self.left -= n as u64;
        Ok(n)
    }
}

type Archive<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

fn part_text(z: &mut Archive<'_>, name: &str) -> Result<Option<String>> {
    let f = match z.by_name(name) {
        Ok(f) => f,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut s = String::new();
    Capped {
        r: f,
        left: MAX_PART_BYTES,
    }
    .read_to_string(&mut s)?;
    Ok(Some(s))
}

/// `xl/` + a relationship target (relative to `xl/`, or absolute from the package root).
fn resolve(target: &str) -> String {
    match target.strip_prefix('/') {
        Some(abs) => abs.to_string(),
        None => format!("xl/{}", target.trim_start_matches("./")),
    }
}

/// The first sheet's part name and the shared-strings part name.
fn locate(z: &mut Archive<'_>) -> Result<(String, String)> {
    let mut first_rel: Option<String> = None;
    if let Some(wb) = part_text(z, "xl/workbook.xml")? {
        let mut r = Reader::new(wb.as_bytes());
        loop {
            match r.event()? {
                Event::Start { name, attrs, .. } if local(&name) == "sheet" => {
                    first_rel = attr(&attrs, "id").map(str::to_string);
                    break;
                }
                Event::Eof => break,
                _ => {}
            }
        }
    }
    let mut sheet = None;
    let mut shared = None;
    if let Some(rels) = part_text(z, "xl/_rels/workbook.xml.rels")? {
        let mut r = Reader::new(rels.as_bytes());
        loop {
            match r.event()? {
                Event::Start { name, attrs, .. } if local(&name) == "Relationship" => {
                    let id = attr(&attrs, "Id").unwrap_or_default();
                    let target = attr(&attrs, "Target").unwrap_or_default();
                    let ty = attr(&attrs, "Type").unwrap_or_default();
                    if first_rel.as_deref() == Some(id) {
                        sheet = Some(resolve(target));
                    }
                    if ty.ends_with("/sharedStrings") {
                        shared = Some(resolve(target));
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
    }
    Ok((
        sheet.unwrap_or_else(|| "xl/worksheets/sheet1.xml".into()),
        shared.unwrap_or_else(|| "xl/sharedStrings.xml".into()),
    ))
}

fn shared_strings(z: &mut Archive<'_>, name: &str) -> Result<Vec<String>> {
    let f = match z.by_name(name) {
        Ok(f) => f,
        Err(zip::result::ZipError::FileNotFound) => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut r = Reader::new(BufReader::new(Capped {
        r: f,
        left: MAX_PART_BYTES,
    }));
    let mut out = Vec::new();
    let mut chars = 0usize;
    loop {
        match r.event()? {
            Event::Start {
                name, empty: false, ..
            } if local(&name) == "si" => {
                let s = r.text_until_end(&name)?;
                chars += s.len();
                if chars > MAX_SHARED_CHARS {
                    bail!("the workbook's text table is too large");
                }
                out.push(s);
            }
            Event::Start {
                name, empty: true, ..
            } if local(&name) == "si" => out.push(String::new()),
            Event::Eof => return Ok(out),
            _ => {}
        }
    }
}

/// Zero-based column of a cell reference (`C7` → 2).
pub fn column_of(r: &str) -> Option<usize> {
    let mut n = 0usize;
    let mut any = false;
    for c in r.chars() {
        if c.is_ascii_alphabetic() {
            n = n * 26 + (c.to_ascii_uppercase() as usize - 'A' as usize + 1);
            any = true;
            if n > 16_384 {
                return None;
            }
        } else {
            break;
        }
    }
    any.then(|| n - 1)
}

/// The column letters of a zero-based index (2 → `C`).
pub fn column_name(mut i: usize) -> String {
    let mut s = Vec::new();
    loop {
        s.push(b'A' + (i % 26) as u8);
        if i < 26 {
            break;
        }
        i = i / 26 - 1;
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

/// Reads the first sheet and calls `f(row number (1-based), cells)` for each non-empty row, in order. `f`
/// returns `false` to stop early. Cells are text as shown: shared and inline strings, numbers as written in the
/// file, booleans as `TRUE`/`FALSE`; gaps between cells are empty strings.
pub fn for_each_row(
    bytes: &[u8],
    mut f: impl FnMut(u32, Vec<String>) -> Result<bool>,
) -> Result<()> {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).context("not a readable XLSX file")?;
    let (sheet, shared) = locate(&mut z)?;
    let strings = shared_strings(&mut z, &shared)?;
    let part = z
        .by_name(&sheet)
        .map_err(|_| anyhow!("the workbook has no sheet ({sheet})"))?;
    let mut r = Reader::new(BufReader::with_capacity(
        64 << 10,
        Capped {
            r: part,
            left: MAX_PART_BYTES,
        },
    ));
    let mut row_no = 0u32;
    let mut row: Vec<String> = Vec::new();
    let mut in_row = false;
    loop {
        match r.event()? {
            Event::Start { name, attrs, empty } if local(&name) == "row" => {
                row_no = attr(&attrs, "r")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(row_no + 1);
                row.clear();
                in_row = !empty;
            }
            Event::End { name } if local(&name) == "row" => {
                in_row = false;
                while row.last().is_some_and(|c| c.is_empty()) {
                    row.pop();
                }
                if !row.is_empty() && !f(row_no, std::mem::take(&mut row))? {
                    return Ok(());
                }
            }
            Event::Start { name, attrs, empty } if in_row && local(&name) == "c" => {
                let col = attr(&attrs, "r").and_then(column_of).unwrap_or(row.len());
                let ty = attr(&attrs, "t").unwrap_or("n").to_string();
                let mut value = String::new();
                if !empty {
                    // <v>…</v>, <is>…</is> or <f>…</f> children, up to </c>.
                    loop {
                        match r.event()? {
                            Event::Start {
                                name: n,
                                empty: false,
                                ..
                            } => {
                                let l = local(&n).to_string();
                                let t = r.text_until_end(&n)?;
                                if l == "v" || l == "is" {
                                    value = t;
                                }
                            }
                            Event::End { name: n } if local(&n) == "c" => break,
                            Event::Eof => bail!("the sheet ends inside a cell"),
                            _ => {}
                        }
                    }
                }
                let text = match ty.as_str() {
                    "s" => value
                        .trim()
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| strings.get(i).cloned())
                        .unwrap_or_default(),
                    "b" => if value.trim() == "1" { "TRUE" } else { "FALSE" }.to_string(),
                    _ => value,
                };
                if col > 16_384 {
                    bail!("a cell beyond the last column");
                }
                if row.len() <= col {
                    row.resize(col + 1, String::new());
                }
                row[col] = text;
            }
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

/// Builds a workbook in memory, one sheet at a time.
pub struct Book {
    zip: zip::ZipWriter<Cursor<Vec<u8>>>,
    sheets: Vec<String>,
}

impl Default for Book {
    fn default() -> Self {
        Book::new()
    }
}

fn opts() -> SimpleFileOptions {
    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)
}

/// A sheet name Excel accepts: at most 31 characters, none of `[]:*?/\`.
fn sheet_name(s: &str, n: usize) -> String {
    let clean: String = s
        .chars()
        .filter(|c| !"[]:*?/\\".contains(*c))
        .take(31)
        .collect();
    if clean.trim().is_empty() {
        format!("Sheet{n}")
    } else {
        clean
    }
}

impl Book {
    pub fn new() -> Book {
        Book {
            zip: zip::ZipWriter::new(Cursor::new(Vec::new())),
            sheets: Vec::new(),
        }
    }

    /// Adds a sheet: a bold, frozen header row, then the rows.
    pub fn sheet(
        &mut self,
        name: &str,
        header: &[&str],
        rows: impl IntoIterator<Item = Vec<Cell>>,
    ) -> Result<()> {
        let n = self.sheets.len() + 1;
        let mut name = sheet_name(name, n);
        if self.sheets.contains(&name) {
            name = format!("Sheet{n}");
        }
        self.sheets.push(name);
        self.zip
            .start_file(format!("xl/worksheets/sheet{n}.xml"), opts())?;
        let w = &mut self.zip;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews><sheetData>"#,
        )?;
        let mut line = String::new();
        let mut write_row = |w: &mut zip::ZipWriter<Cursor<Vec<u8>>>,
                             r: usize,
                             cells: &[Cell],
                             style: &str|
         -> Result<()> {
            line.clear();
            line.push_str(&format!("<row r=\"{r}\">"));
            for (i, c) in cells.iter().enumerate() {
                let at = format!("{}{r}", column_name(i));
                match c {
                    Cell::Empty => {}
                    Cell::Num(v) if v.is_finite() => {
                        line.push_str(&format!("<c r=\"{at}\"{style}><v>{v}</v></c>"));
                    }
                    Cell::Num(_) => {}
                    Cell::Text(t) => line.push_str(&format!(
                        "<c r=\"{at}\" t=\"inlineStr\"{style}><is><t xml:space=\"preserve\">{}</t></is></c>",
                        escape(t)
                    )),
                }
            }
            line.push_str("</row>");
            w.write_all(line.as_bytes())?;
            Ok(())
        };
        let head: Vec<Cell> = header.iter().map(|h| Cell::text(*h)).collect();
        write_row(w, 1, &head, " s=\"1\"")?;
        for (i, r) in rows.into_iter().enumerate() {
            write_row(w, i + 2, &r, "")?;
        }
        w.write_all(b"</sheetData></worksheet>")?;
        Ok(())
    }

    /// Writes the workbook's other parts and returns the file.
    pub fn finish(mut self) -> Result<Vec<u8>> {
        if self.sheets.is_empty() {
            self.sheet("Sheet1", &[], Vec::new())?;
        }
        let z = &mut self.zip;
        let n = self.sheets.len();
        let mut types = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#,
        );
        for i in 1..=n {
            types.push_str(&format!(r#"<Override PartName="/xl/worksheets/sheet{i}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#));
        }
        types.push_str("</Types>");
        z.start_file("[Content_Types].xml", opts())?;
        z.write_all(types.as_bytes())?;
        z.start_file("_rels/.rels", opts())?;
        z.write_all(br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#)?;
        let mut wb = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>"#,
        );
        let mut rels = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        );
        for (i, name) in self.sheets.iter().enumerate() {
            let k = i + 1;
            wb.push_str(&format!(
                r#"<sheet name="{}" sheetId="{k}" r:id="rId{k}"/>"#,
                escape(name)
            ));
            rels.push_str(&format!(r#"<Relationship Id="rId{k}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{k}.xml"/>"#));
        }
        wb.push_str("</sheets></workbook>");
        rels.push_str(&format!(r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#, n + 1));
        z.start_file("xl/workbook.xml", opts())?;
        z.write_all(wb.as_bytes())?;
        z.start_file("xl/_rels/workbook.xml.rels", opts())?;
        z.write_all(rels.as_bytes())?;
        z.start_file("xl/styles.xml", opts())?;
        z.write_all(br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/></cellXfs></styleSheet>"#)?;
        Ok(self.zip.finish()?.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns() {
        assert_eq!(column_of("A1"), Some(0));
        assert_eq!(column_of("AA10"), Some(26));
        assert_eq!(column_name(0), "A");
        assert_eq!(column_name(25), "Z");
        assert_eq!(column_name(26), "AA");
        assert_eq!(column_name(701), "ZZ");
        assert_eq!(column_name(702), "AAA");
        for i in [0, 5, 26, 27, 700, 702, 16_000] {
            assert_eq!(column_of(&format!("{}3", column_name(i))), Some(i));
        }
    }

    #[test]
    fn write_then_read() {
        let mut b = Book::new();
        b.sheet(
            "Fills",
            &["a", "b", "c"],
            vec![
                vec![Cell::text("x <&> y"), Cell::Num(1.25), Cell::Empty],
                vec![Cell::Empty, Cell::Num(-3.0), Cell::text("z")],
            ],
        )
        .unwrap();
        b.sheet("Second", &["only"], vec![vec![Cell::text("2nd")]])
            .unwrap();
        let bytes = b.finish().unwrap();
        assert!(is_xlsx(&bytes));
        let mut rows = Vec::new();
        for_each_row(&bytes, |n, r| {
            rows.push((n, r));
            Ok(true)
        })
        .unwrap();
        assert_eq!(
            rows,
            vec![
                (1, vec!["a".into(), "b".into(), "c".into()]),
                (2, vec!["x <&> y".into(), "1.25".into()]),
                (3, vec!["".into(), "-3".into(), "z".into()]),
            ]
        );
    }

    #[test]
    fn shared_strings_and_booleans() {
        // A workbook as spreadsheet programs write it: shared strings, a boolean, a prefixed namespace.
        let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = opts();
        z.start_file("xl/workbook.xml", o).unwrap();
        z.write_all(br#"<workbook xmlns:r="r"><sheets><sheet name="S" sheetId="1" r:id="rId7"/></sheets></workbook>"#).unwrap();
        z.start_file("xl/_rels/workbook.xml.rels", o).unwrap();
        z.write_all(br#"<Relationships><Relationship Id="rId7" Type="x/worksheet" Target="/xl/worksheets/data.xml"/><Relationship Id="rId8" Type="x/sharedStrings" Target="strings.xml"/></Relationships>"#).unwrap();
        z.start_file("xl/strings.xml", o).unwrap();
        z.write_all(
            br#"<sst><si><t>Time</t></si><si><r><t>Sym</t></r><r><t>bol</t></r></si><si/></sst>"#,
        )
        .unwrap();
        z.start_file("xl/worksheets/data.xml", o).unwrap();
        z.write_all(br#"<x:worksheet xmlns:x="m"><x:sheetData><x:row r="2"><x:c r="A2" t="s"><x:v>0</x:v></x:c><x:c r="C2" t="s"><x:v>1</x:v></x:c></x:row><x:row r="3"><x:c r="A3" t="b"><x:v>1</x:v></x:c><x:c r="B3"><x:f>1+1</x:f><x:v>2</x:v></x:c></x:row><x:row r="4"/></x:sheetData></x:worksheet>"#).unwrap();
        let bytes = z.finish().unwrap().into_inner();
        let mut rows = Vec::new();
        for_each_row(&bytes, |n, r| {
            rows.push((n, r));
            Ok(true)
        })
        .unwrap();
        assert_eq!(
            rows,
            vec![
                (2, vec!["Time".into(), "".into(), "Symbol".into()]),
                (3, vec!["TRUE".into(), "2".into()]),
            ]
        );
    }

    #[test]
    fn garbage_is_refused() {
        assert!(for_each_row(b"PK\x03\x04not really", |_, _| Ok(true)).is_err());
    }
}
