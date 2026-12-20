use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use axum::http::Request;
use sealpilot_kernel::events::Side;
use sealpilot_kernel::exchange::{HistFill, HistIncome, HistoryCursor, IncomeKind, PosSide};
use sealpilot_kernel::stores::{AccountInfo, AccountStore};
use sealpilot_kernel::testing::{manifest_toml, test_kernel, FnPlugin, TestKernel};
use sealpilot_kernel::{HistoryJob, KernelError, Manifest, SyncStatus, TradeWriter, Trust};
use sealpilot_plugin_io_common::{xlsx, Cell};
use serde_json::json;
use tower::ServiceExt;

use super::*;
use crate::parse::Record;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn fills(p: &Parsed) -> Vec<HistFill> {
    p.records
        .iter()
        .filter_map(|(_, r)| match r {
            Record::Fill(f) => Some(f.clone()),
            _ => None,
        })
        .collect()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

// ---------------------------------------------------------------------------------------------- parsers

/// 2025-03-03 08:00:01 UTC and friends.
fn utc(s: &str) -> i64 {
    parse::parse_time(s, 0, false).unwrap()
}

#[test]
fn parser_fixtures_per_format() {
    struct Case {
        file: &'static str,
        format: &'static str,
        fills: usize,
        check: fn(&Parsed),
    }
    let cases = [
        Case {
            file: "binance_futures.csv",
            format: "binance_futures",
            fills: 4,
            check: |p| {
                let f = fills(p);
                assert_eq!(f[0].inst, "BTCUSDT");
                assert_eq!(f[0].side, Side::Buy);
                assert_eq!(f[0].ts, utc("2025-03-03 08:00:01"));
                assert!(close(f[0].fee, -0.36));
                assert!(close(f[1].realized, 10.0));
                // A fee in BNB cannot be priced: counted as 0 and reported.
                assert_eq!(f[2].fee, 0.0);
                assert!(p.unpriced_fees.contains("BNB"));
                assert!(!p.computed_realized);
            },
        },
        Case {
            file: "binance_spot.csv",
            format: "binance_spot",
            fills: 2,
            check: |p| {
                let f = fills(p);
                assert!(close(f[0].qty, 0.002));
                // A fee in the coin itself is priced at the fill.
                assert!(close(f[0].fee, -0.000002 * 95000.0));
                assert!(close(f[1].fee, -0.192));
                // FIFO: (96000 − 95000) × 0.002.
                assert!(close(f[1].realized, 2.0));
                assert!(p.computed_realized);
            },
        },
        Case {
            file: "binance_income.csv",
            format: "binance_income",
            fills: 0,
            check: |p| {
                assert_eq!(p.records.len(), 2);
                assert_eq!(p.skipped, 1);
                match &p.records[0].1 {
                    Record::Income(i) => {
                        assert_eq!(i.kind, IncomeKind::Funding);
                        assert!(close(i.amount, -0.25));
                        assert_eq!(i.tx_id, "9001");
                    }
                    r => panic!("{r:?}"),
                }
            },
        },
        Case {
            file: "okx.csv",
            format: "okx",
            fills: 2,
            check: |p| {
                // A title row before the header; times in UTC+8 by the header.
                assert_eq!(p.header_row, 1);
                assert_eq!(p.tz_offset_min, 480);
                let f = fills(p);
                assert_eq!(f[0].ts, utc("2025-04-01 08:00:00"));
                assert_eq!(f[0].trade_id, "1001");
                assert_eq!(f[0].order_id, "5001");
                assert!(close(f[0].fee, -16.0));
                assert!(close(f[1].realized, 400.0));
            },
        },
        Case {
            file: "okx_zh.csv",
            format: "okx",
            fills: 2,
            check: |p| {
                let f = fills(p);
                assert_eq!(f[0].side, Side::Buy);
                assert_eq!(f[1].side, Side::Sell);
                assert!(close(f[1].realized, 40.0));
            },
        },
        Case {
            file: "bybit.csv",
            format: "bybit",
            fills: 2,
            check: |p| {
                let f = fills(p);
                assert_eq!(f[0].side, Side::Sell);
                assert!(close(f[0].fee, -0.8277));
                assert_eq!(f[0].trade_id, "a1b2");
                assert!(close(f[1].realized, 100.0));
            },
        },
        Case {
            file: "gate.csv",
            format: "gate",
            fills: 2,
            check: |p| {
                let f = fills(p);
                assert_eq!(f[1].side, Side::Sell, "a negative size sells");
                assert!(close(f[1].qty, 100.0));
                assert!(f[1].maker);
            },
        },
        Case {
            file: "bitget.csv",
            format: "bitget",
            fills: 2,
            check: |p| {
                let f = fills(p);
                assert_eq!((f[0].side, f[0].pos_side), (Side::Sell, PosSide::Short));
                assert_eq!((f[1].side, f[1].pos_side), (Side::Buy, PosSide::Short));
                assert!(close(f[1].realized, 20.0));
            },
        },
        Case {
            file: "generic_journal.csv",
            format: "generic",
            fills: 2,
            check: |p| {
                let f = fills(p);
                assert_eq!(f[0].ts, utc("2025-09-15 09:30:00"));
                assert_eq!(f[1].ts, utc("2025-09-15 14:45:00"));
                assert!(close(f[0].fee, -0.5));
                assert!(close(f[1].realized, 50.0));
            },
        },
        Case {
            file: "sealpilot.csv",
            format: "sealpilot",
            fills: 2,
            check: |p| {
                assert_eq!(p.records.len(), 3);
                let f = fills(p);
                assert_eq!(f[0].pos_side, PosSide::Long);
                assert!(close(f[0].fee, -4.0));
                assert!(close(f[1].realized, 100.0));
                assert!(f[1].maker && !f[0].maker);
                assert!(
                    matches!(&p.records[1].1, Record::Income(i) if i.tx_id == "f1" && close(i.amount, -1.5))
                );
            },
        },
    ];
    for c in cases {
        let p = parse::parse(&fixture(c.file), &Options::default(), Depth::Full)
            .unwrap_or_else(|e| panic!("{}: {e:#}", c.file));
        assert_eq!(p.format.map(|f| f.id), Some(c.format), "{}", c.file);
        assert_eq!(p.error_count, 0, "{}: {:?}", c.file, p.errors);
        assert_eq!(fills(&p).len(), c.fills, "{}", c.file);
        (c.check)(&p);
    }
}

#[test]
fn xlsx_files_read_like_csv() {
    let mut b = xlsx::Book::new();
    b.sheet(
        "Trade History",
        &[
            "Date(UTC)",
            "Symbol",
            "Side",
            "Price",
            "Quantity",
            "Fee",
            "Fee Coin",
            "Realized Profit",
        ],
        vec![
            vec![
                Cell::text("2025-03-03 08:00:01"),
                Cell::text("BTCUSDT"),
                Cell::text("BUY"),
                Cell::Num(90000.0),
                Cell::Num(0.01),
                Cell::Num(0.36),
                Cell::text("USDT"),
                Cell::Num(0.0),
            ],
            // A spreadsheet date (serial number) instead of text.
            vec![
                Cell::Num(45719.3958333333),
                Cell::text("BTCUSDT"),
                Cell::text("SELL"),
                Cell::Num(91000.0),
                Cell::Num(0.01),
                Cell::Num(0.364),
                Cell::text("USDT"),
                Cell::Num(10.0),
            ],
        ],
    )
    .unwrap();
    let p = parse::parse(&b.finish().unwrap(), &Options::default(), Depth::Full).unwrap();
    assert_eq!(p.kind, "xlsx");
    assert_eq!(p.format.map(|f| f.id), Some("binance_futures"));
    let f = fills(&p);
    assert_eq!(f.len(), 2);
    assert_eq!(f[1].ts, utc("2025-03-03 09:30:00"));
    assert!(close(f[1].realized, 10.0));
}

#[test]
fn contracts_need_a_contract_size() {
    let file = fixture("okx_contracts.csv");
    let p = parse::parse(&file, &Options::default(), Depth::Full).unwrap();
    assert_eq!(p.error_count, 2);
    assert_eq!(p.errors[0].code, "contracts");
    assert_eq!(p.errors[0].line, 2);
    let mut o = Options::default();
    o.multipliers.insert("BTC-USDT-SWAP".into(), 0.01);
    let p = parse::parse(&file, &o, Depth::Full).unwrap();
    assert_eq!(p.error_count, 0);
    assert!(close(fills(&p)[0].qty, 0.05));
    // Gate sizes are contracts too: the size applies per symbol.
    let mut o = Options::default();
    o.multipliers.insert("BTC_USDT".into(), 0.0001);
    let p = parse::parse(&fixture("gate.csv"), &o, Depth::Full).unwrap();
    assert!(close(fills(&p)[0].qty, 0.01));
    assert!(close(fills(&p)[1].realized, 10.0));
}

// ---------------------------------------------------------------------------------------------- mapping

#[test]
fn unknown_layout_is_mapped_by_hand_and_bad_cells_are_pointed_out() {
    let file = fixture("unknown_semicolon.csv");
    let p = parse::parse(&file, &Options::default(), Depth::Check).unwrap();
    assert!(p.format.is_none());
    assert!(p.mapping.is_empty());
    assert_eq!(p.header, vec!["Datum", "Symbol", "Seite", "Menge", "Preis"]);
    assert_eq!(p.kind, "csv;");
    let mut o = Options {
        mapping: Some(
            [
                ("time", 0),
                ("symbol", 1),
                ("side", 2),
                ("qty", 3),
                ("price", 4),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
        ),
        ..Default::default()
    };
    let p = parse::parse(&file, &o, Depth::Full).unwrap();
    assert_eq!(p.rows, 3);
    assert_eq!(fills(&p).len(), 2);
    let f = fills(&p);
    // Day first (15 > 12), decimal comma.
    assert_eq!(f[0].ts, utc("2025-09-15 09:30:00"));
    assert!(close(f[0].px, 0.45));
    assert!(close(f[1].realized, 20.0));
    // The wrong cell is named with its row and column.
    assert_eq!(p.error_count, 1);
    let e = &p.errors[0];
    assert_eq!(
        (e.line, e.field, e.code, e.value.as_str()),
        (4, Some("qty"), "bad_number", "abc")
    );
    assert!(p.preview[2].error.is_some());
    // Times in the owner's zone when the file has none.
    o.tz_offset_min = Some(120);
    let p = parse::parse(&file, &o, Depth::Full).unwrap();
    assert_eq!(fills(&p)[0].ts, utc("2025-09-15 07:30:00"));
    // An unknown field id is refused.
    o.mapping = Some([("colour".to_string(), 1)].into_iter().collect());
    assert!(parse::parse(&file, &o, Depth::Full).is_err());
}

#[test]
fn mapping_overrides_a_detected_layout() {
    // Map the Binance file's "Amount" (quote value) as the quantity on purpose.
    let file = fixture("binance_futures.csv");
    let o = Options {
        format: Some("binance_futures".into()),
        mapping: Some(
            [
                ("time", 0),
                ("symbol", 1),
                ("side", 2),
                ("price", 3),
                ("qty", 5),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
        ),
        ..Default::default()
    };
    let p = parse::parse(&file, &o, Depth::Full).unwrap();
    assert!(close(fills(&p)[0].qty, 900.0));
    // No realized column mapped: worked out FIFO.
    assert!(p.computed_realized);
}

// ---------------------------------------------------------------------------------------------- store

#[derive(Default)]
struct Mem {
    accounts: Mutex<Vec<AccountInfo>>,
    /// (account, import, fill)
    fills: Mutex<Vec<(i64, Option<i64>, HistFill)>>,
    income: Mutex<Vec<(i64, Option<i64>, HistIncome)>>,
    /// (account, source, trip)
    trips: Mutex<Vec<(i64, String, Value)>>,
}

impl Mem {
    fn with_accounts(list: &[(i64, &str, &str)]) -> Arc<Mem> {
        let m = Mem::default();
        *m.accounts.lock().unwrap() = list
            .iter()
            .map(|(id, ex, kind)| AccountInfo {
                id: *id,
                exchange: ex.to_string(),
                kind: kind.to_string(),
                label: format!("label-{id}"),
            })
            .collect();
        Arc::new(m)
    }
    fn fill_count(&self, account: i64) -> usize {
        self.fills
            .lock()
            .unwrap()
            .iter()
            .filter(|f| f.0 == account)
            .count()
    }
    fn trip_nets(&self, account: i64) -> Vec<f64> {
        let mut v: Vec<f64> = self
            .trips
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.0 == account)
            .map(|t| t.2["net"].as_f64().unwrap())
            .collect();
        v.sort_by(f64::total_cmp);
        v
    }
}

#[async_trait]
impl AccountStore for Mem {
    async fn accounts(&self) -> Result<Vec<AccountInfo>> {
        Ok(self.accounts.lock().unwrap().clone())
    }
}

fn income_key(i: &HistIncome) -> (String, String, String, i64) {
    (
        format!("{:?}", i.kind),
        i.inst.clone(),
        i.tx_id.clone(),
        i.ts / 1000,
    )
}

#[async_trait]
impl TradeWriter for Mem {
    async fn cursor(&self, _: i64, _: &str) -> Result<HistoryCursor> {
        Ok(HistoryCursor::default())
    }
    async fn insert_fills(&self, account: i64, fills: &[HistFill]) -> Result<Vec<HistFill>> {
        Ok(self.insert_import(account, 0, fills, &[]).await?.0)
    }
    async fn insert_income(&self, account: i64, rows: &[HistIncome]) -> Result<usize> {
        Ok(self.insert_import(account, 0, &[], rows).await?.1)
    }
    async fn fills(&self, account: i64) -> Result<Vec<HistFill>> {
        let mut v: Vec<HistFill> = self
            .fills
            .lock()
            .unwrap()
            .iter()
            .filter(|f| f.0 == account)
            .map(|f| f.2.clone())
            .collect();
        v.sort_by_key(|f| f.ts);
        Ok(v)
    }
    async fn income(&self, account: i64) -> Result<Vec<HistIncome>> {
        Ok(self
            .income
            .lock()
            .unwrap()
            .iter()
            .filter(|f| f.0 == account)
            .map(|f| f.2.clone())
            .collect())
    }
    async fn trips(&self, account: i64, source: Option<&str>) -> Result<Vec<Value>> {
        Ok(self
            .trips
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.0 == account && source.is_none_or(|s| s == t.1))
            .map(|t| t.2.clone())
            .collect())
    }
    async fn save_trips(
        &self,
        account: i64,
        source: &str,
        trips: &[Value],
        replace: bool,
    ) -> Result<()> {
        let mut have = self.trips.lock().unwrap();
        if replace {
            have.retain(|t| !(t.0 == account && t.1 == source));
        }
        for t in trips {
            match have
                .iter_mut()
                .find(|x| x.0 == account && x.2["key"] == t["key"])
            {
                Some(x) => x.2 = t.clone(),
                None => have.push((account, source.to_string(), t.clone())),
            }
        }
        Ok(())
    }
    async fn set_income_cursor(&self, _: i64, _: i64) -> Result<()> {
        Ok(())
    }
    async fn set_sync_status(&self, _: i64, _: &SyncStatus) -> Result<()> {
        Ok(())
    }
    async fn jobs(&self, _: i64) -> Result<Vec<HistoryJob>> {
        Ok(vec![])
    }
    async fn find_job(&self, _: i64, _: &str, _: i64, _: i64) -> Result<Option<HistoryJob>> {
        Ok(None)
    }
    async fn add_job(&self, _: &HistoryJob) -> Result<i64> {
        Ok(1)
    }
    async fn set_job(&self, _: i64, _: &str, _: Option<i64>) -> Result<()> {
        Ok(())
    }
    async fn add_manual_account(&self, exchange: &str, label: &str) -> Result<i64> {
        let mut a = self.accounts.lock().unwrap();
        let id = a.iter().map(|x| x.id).max().unwrap_or(0) + 1;
        a.push(AccountInfo {
            id,
            exchange: exchange.into(),
            kind: MANUAL_KIND.into(),
            label: label.into(),
        });
        Ok(id)
    }
    async fn insert_import(
        &self,
        account: i64,
        import: i64,
        fills: &[HistFill],
        income: &[HistIncome],
    ) -> Result<(Vec<HistFill>, usize)> {
        let tag = (import != 0).then_some(import);
        let mut have = self.fills.lock().unwrap();
        let mut ids: std::collections::HashSet<(String, String)> = have
            .iter()
            .filter(|h| h.0 == account)
            .map(|h| (h.2.inst.clone(), h.2.trade_id.clone()))
            .collect();
        let mut new = Vec::new();
        for f in fills {
            if !ids.insert((f.inst.clone(), f.trade_id.clone())) {
                continue;
            }
            have.push((account, tag, f.clone()));
            new.push(f.clone());
        }
        let mut inc = self.income.lock().unwrap();
        let mut n = 0;
        for i in income {
            if inc
                .iter()
                .any(|h| h.0 == account && income_key(&h.2) == income_key(i))
            {
                continue;
            }
            inc.push((account, tag, i.clone()));
            n += 1;
        }
        Ok((new, n))
    }
    async fn delete_import(&self, account: i64, import: i64) -> Result<(u64, u64)> {
        let mut f = self.fills.lock().unwrap();
        let before = f.len();
        f.retain(|x| !(x.0 == account && x.1 == Some(import)));
        let df = (before - f.len()) as u64;
        let mut i = self.income.lock().unwrap();
        let before = i.len();
        i.retain(|x| !(x.0 == account && x.1 == Some(import)));
        Ok((df, (before - i.len()) as u64))
    }
}

async fn kernel(mem: Arc<Mem>, extra: Vec<Box<dyn Plugin>>) -> TestKernel {
    let mut b = test_kernel()
        .plugin(plugin())
        .trade_writer(mem.clone())
        .accounts(mem);
    for p in extra {
        b = b.plugin(p);
    }
    b.start().await.unwrap()
}

async fn send(tk: &TestKernel, method: &str, uri: &str, body: Vec<u8>) -> (StatusCode, Value) {
    let res = tk
        .router()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let st = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 64 << 20)
        .await
        .unwrap();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn import_uri(name: &str, opts: Value) -> String {
    format!(
        "/api/p/{ID}/import?name={}&opts={}",
        enc(name),
        enc(&opts.to_string())
    )
}

// ---------------------------------------------------------------------------------------------- dedupe

#[tokio::test]
async fn importing_twice_changes_nothing() {
    let mem = Mem::with_accounts(&[]);
    let tk = kernel(mem.clone(), vec![]).await;
    let file = fixture("generic_journal.csv");
    let (st, v) = send(
        &tk,
        "POST",
        &import_uri(
            "journal.csv",
            json!({"new_account": {"label": "Old journal", "exchange": "binance"}}),
        ),
        file.clone(),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["new_fills"], 2);
    assert_eq!(v["created_account"], true);
    let account = v["account"].as_i64().unwrap();
    assert_eq!(mem.accounts.lock().unwrap()[0].kind, MANUAL_KIND);
    assert_eq!(mem.trip_nets(account).len(), 1);
    let fills_before = mem.fills.lock().unwrap().clone();
    let trips_before = mem.trips.lock().unwrap().clone();

    // The same file again, into the same account: every row is a duplicate, nothing is written or recorded.
    let (st, v) = send(
        &tk,
        "POST",
        &import_uri("journal.csv", json!({"account": account})),
        file.clone(),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["new_fills"], 0);
    assert_eq!(v["duplicates"], 2);
    assert!(v["import_id"].is_null());
    assert_eq!(mem.fills.lock().unwrap().clone(), fills_before);
    assert_eq!(mem.trips.lock().unwrap().clone(), trips_before);
    let (_, list) = send(&tk, "GET", &format!("/api/p/{ID}/imports"), vec![]).await;
    assert_eq!(list["imports"].as_array().unwrap().len(), 1);
}

#[test]
fn dedupe_by_id_by_content_and_alike_rows() {
    let f = |id: &str, ts: i64, qty: f64| HistFill {
        inst: "BTCUSDT".into(),
        ts,
        side: Side::Buy,
        pos_side: PosSide::Both,
        px: 100.0,
        qty,
        fee: 0.0,
        realized: 0.0,
        maker: false,
        trade_id: id.into(),
        order_id: String::new(),
    };
    // Stored from the API: exchange ids, millisecond times.
    let stored = vec![f("777", 1_000_250, 1.0), f("778", 5_000_000, 2.0)];
    let file = vec![
        Record::Fill(f("777", 1_000_000, 1.0)), // same id
        Record::Fill(f("", 5_000_900, 2.0)),    // same content, no id (same second)
        Record::Fill(f("", 9_000_000, 3.0)),    // new
        Record::Fill(f("", 9_000_000, 3.0)),    // a second, identical fill: kept
    ];
    let plan = dedupe::plan(file.clone(), &stored, &[]);
    assert_eq!(plan.duplicates, 2);
    assert_eq!(plan.fills.len(), 2);
    assert_ne!(plan.fills[0].trade_id, plan.fills[1].trade_id);
    assert!(plan.fills[0].trade_id.starts_with("h:"));
    // Again on top of the result: nothing new.
    let mut all = stored.clone();
    all.extend(plan.fills.clone());
    let again = dedupe::plan(file, &all, &[]);
    assert_eq!((again.fills.len(), again.duplicates), (0, 4));
    // Income: by transaction id, else content.
    let inc = |tx: &str, ts: i64| HistIncome {
        ts,
        kind: IncomeKind::Funding,
        inst: "BTCUSDT".into(),
        amount: -0.5,
        tx_id: tx.into(),
    };
    let plan = dedupe::plan(
        vec![
            Record::Income(inc("", 8_000_400)),
            Record::Income(inc("x9", 9_000_000)),
        ],
        &[],
        &[inc("x1", 8_000_000)],
    );
    assert_eq!((plan.income.len(), plan.duplicates), (1, 1));
}

#[tokio::test]
async fn an_overlapping_file_adds_only_its_new_rows() {
    // A Binance account with two fills from the API (exchange ids).
    let mem = Mem::with_accounts(&[(1, "binance", "binance_um")]);
    let tk = kernel(mem.clone(), vec![]).await;
    let w: &dyn TradeWriter = &*mem;
    let api = parse::parse(
        &fixture("binance_futures.csv"),
        &Options::default(),
        Depth::Full,
    )
    .unwrap();
    let mut first_two: Vec<HistFill> = fills(&api).into_iter().take(2).collect();
    first_two[0].trade_id = "100".into();
    first_two[1].trade_id = "101".into();
    first_two[0].ts += 123; // the API has milliseconds
    w.insert_fills(1, &first_two).await.unwrap();
    let (st, v) = send(
        &tk,
        "POST",
        &import_uri("export.csv", json!({"account": 1})),
        fixture("binance_futures.csv"),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["new_fills"], 2);
    assert_eq!(v["duplicates"], 2);
    assert_eq!(mem.fill_count(1), 4);
    // Rebuilt from every fill: the BTC and the ETH trade.
    assert_eq!(mem.trip_nets(1).len(), 2);
}

// ---------------------------------------------------------------------------------------------- undo

#[tokio::test]
async fn undo_deletes_exactly_that_import() {
    let mem = Mem::with_accounts(&[(1, "binance", "binance_um")]);
    let tk = kernel(mem.clone(), vec![]).await;
    let (_, a) = send(
        &tk,
        "POST",
        &import_uri("fut.csv", json!({"account": 1})),
        fixture("binance_futures.csv"),
    )
    .await;
    let (_, b) = send(
        &tk,
        "POST",
        &import_uri("funding.csv", json!({"account": 1})),
        fixture("binance_income.csv"),
    )
    .await;
    let (_, c) = send(
        &tk,
        "POST",
        &import_uri("bybit.csv", json!({"account": 1})),
        fixture("bybit.csv"),
    )
    .await;
    assert_eq!(a["new_fills"], 4);
    assert_eq!(b["new_income"], 2);
    assert_eq!(c["new_fills"], 2);
    assert_eq!(mem.fill_count(1), 6);
    assert_eq!(mem.trip_nets(1).len(), 3);
    // BTC's trade got the funding paid while it was open (08:00:01 → 09:30, funding at 09:00).
    let funded: f64 = mem
        .trips
        .lock()
        .unwrap()
        .iter()
        .map(|t| t.2["funding"].as_f64().unwrap())
        .sum();
    assert!(close(funded, 0.10));

    let a_id = a["import_id"].as_i64().unwrap();
    let (st, v) = send(
        &tk,
        "DELETE",
        &format!("/api/p/{ID}/imports/{a_id}"),
        vec![],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["deleted_fills"], 4);
    assert_eq!(v["deleted_income"], 0);
    // Only Bybit's fills and the funding rows remain; trades rebuilt from them.
    assert_eq!(mem.fill_count(1), 2);
    assert!(mem
        .fills
        .lock()
        .unwrap()
        .iter()
        .all(|f| f.2.inst == "SOLUSDT"));
    assert_eq!(mem.income.lock().unwrap().len(), 2);
    assert_eq!(mem.trip_nets(1).len(), 1);
    // Undone once only; the list says so.
    let (st, _) = send(
        &tk,
        "DELETE",
        &format!("/api/p/{ID}/imports/{a_id}"),
        vec![],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (_, list) = send(&tk, "GET", &format!("/api/p/{ID}/imports"), vec![]).await;
    let rows = list["imports"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows.iter().find(|r| r["id"] == a_id).unwrap()["status"],
        "undone"
    );
    // The same file can come back after an undo.
    let (_, again) = send(
        &tk,
        "POST",
        &import_uri("fut.csv", json!({"account": 1})),
        fixture("binance_futures.csv"),
    )
    .await;
    assert_eq!(again["new_fills"], 4);
}

#[tokio::test]
async fn reported_trades_are_kept_and_old_history_is_added() {
    // An OKX account: OKX reports its own trades; imported fills older than them become trades of their own.
    let mem = Mem::with_accounts(&[(1, "okx", "okx")]);
    let tk = kernel(mem.clone(), vec![]).await;
    let reported = json!({"key": "pos-1", "inst": "BTC-USDT-SWAP", "base": "BTC", "dir": "long",
        "opened_ms": utc("2025-04-01 07:00:00"), "closed_ms": utc("2025-04-01 13:00:00"), "entry_px": 80000.0,
        "exit_px": 80800.0, "max_qty": 0.5, "notional": 40000.0, "gross": 400.0, "fee": -32.16, "funding": 0.0,
        "net": 367.84, "liquidated": false, "carried": false, "leverage": null, "facts": null});
    mem.trips.lock().unwrap().push((1, "okx".into(), reported));
    let (_, v) = send(
        &tk,
        "POST",
        &import_uri("okx.csv", json!({"account": 1})),
        fixture("okx.csv"),
    )
    .await;
    assert_eq!(v["new_fills"], 2);
    // Overlaps the reported trade: not added twice.
    assert_eq!(mem.trip_nets(1).len(), 1);
    let (_, v) = send(
        &tk,
        "POST",
        &import_uri("bybit.csv", json!({"account": 1})),
        fixture("bybit.csv"),
    )
    .await;
    assert_eq!(v["new_fills"], 2);
    assert_eq!(mem.trip_nets(1).len(), 2);
    assert!(mem
        .trips
        .lock()
        .unwrap()
        .iter()
        .any(|t| t.1 == IMPORT_SOURCE));
}

// ---------------------------------------------------------------------------------------------- refusals

#[tokio::test]
async fn refusals() {
    let mem = Mem::with_accounts(&[(1, "binance", "binance_um"), (2, "okx", "pending")]);
    let tk = kernel(mem.clone(), vec![]).await;
    // No target.
    let (st, _) = send(
        &tk,
        "POST",
        &import_uri("a.csv", json!({})),
        fixture("bybit.csv"),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // A half-added account or one that does not exist.
    let (st, _) = send(
        &tk,
        "POST",
        &import_uri("a.csv", json!({"account": 2})),
        fixture("bybit.csv"),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // Unknown layout without a mapping.
    let (st, _) = send(
        &tk,
        "POST",
        &import_uri("a.csv", json!({"account": 1})),
        fixture("unknown_semicolon.csv"),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Wrong rows stop the import unless the owner leaves them out.
    let mapping = json!({"time": 0, "symbol": 1, "side": 2, "qty": 3, "price": 4});
    let (st, v) = send(
        &tk,
        "POST",
        &import_uri("a.csv", json!({"account": 1, "mapping": mapping})),
        fixture("unknown_semicolon.csv"),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["details"]["error_rows"][0]["line"], 4);
    assert_eq!(mem.fill_count(1), 0);
    let (st, v) = send(
        &tk,
        "POST",
        &import_uri(
            "a.csv",
            json!({"account": 1, "mapping": mapping, "skip_errors": true}),
        ),
        fixture("unknown_semicolon.csv"),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        (v["new_fills"].as_i64(), v["errors"].as_i64()),
        (Some(2), Some(1))
    );
    // Empty and oversized bodies.
    let (st, _) = send(
        &tk,
        "POST",
        &import_uri("a.csv", json!({"account": 1})),
        vec![],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send(
        &tk,
        "POST",
        &format!("/api/p/{ID}/preview"),
        vec![b'a'; MAX_BYTES + 1],
    )
    .await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn preview_reports_layout_rows_and_errors() {
    let tk = kernel(Mem::with_accounts(&[]), vec![]).await;
    let (st, v) = send(
        &tk,
        "POST",
        &format!("/api/p/{ID}/preview?name=okx.csv"),
        fixture("okx_contracts.csv"),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["format"]["id"], "okx");
    assert_eq!(v["total"], 2);
    assert_eq!(v["errors"], 2);
    assert_eq!(v["rows"][0]["error"]["code"], "contracts");
    assert_eq!(v["symbols"]["BTC-USDT-SWAP"], 2);
    let (_, v) = send(
        &tk,
        "POST",
        &format!("/api/p/{ID}/preview"),
        fixture("unknown_semicolon.csv"),
    )
    .await;
    assert_eq!(v["needs_mapping"], true);
    assert_eq!(v["headers"][2], "Seite");
    let (_, f) = send(&tk, "GET", &format!("/api/p/{ID}/formats"), vec![]).await;
    assert!(f["formats"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["id"] == "bitget"));
    // The template is a generic file the importer reads.
    let p = parse::parse(TEMPLATE.as_bytes(), &Options::default(), Depth::Full).unwrap();
    assert_eq!(p.format.map(|f| f.id), Some("generic"));
    assert_eq!(p.error_count, 0);
}

// ---------------------------------------------------------------------------------------------- permissions

#[test]
fn write_trades_is_refused_to_any_other_plugin() {
    let toml = |id: &str| manifest_toml(id, "[permissions]\nwrite = [\"trades\"]");
    // The two official writers.
    for id in ["sync.history", "import.csv"] {
        assert!(
            Manifest::parse(&toml(id))
                .unwrap()
                .check_trust(Trust::Official)
                .is_ok(),
            "{id}"
        );
    }
    // An official plugin not on the list.
    assert!(Manifest::parse(&toml("export.reports"))
        .unwrap()
        .check_trust(Trust::Official)
        .is_err());
    // A marketplace or developer plugin, whatever its id.
    for id in ["acme.importer", "import.csv"] {
        let m = Manifest::parse(&toml(id).replace("kind = \"builtin\"", "kind = \"wasm\""));
        if let Ok(m) = m {
            assert!(m.check_trust(Trust::Reviewed).is_err(), "{id}");
            assert!(m.check_trust(Trust::Developer).is_err(), "{id}");
        }
    }
    // The ids are reserved too.
    let m = Manifest::parse(
        &manifest_toml("import.fake", "").replace("kind = \"builtin\"", "kind = \"wasm\""),
    )
    .unwrap();
    assert!(m.check_trust(Trust::Developer).is_err());
}

#[tokio::test]
async fn a_plugin_without_the_grant_cannot_write_trades() {
    let mem = Mem::with_accounts(&[(1, "binance", "binance_um")]);
    let slot: Arc<Mutex<Option<Ctx>>> = Arc::default();
    let s2 = slot.clone();
    let other = FnPlugin::new(
        &manifest_toml(
            "acme.reader",
            "[permissions]\nread = [\"trades\", \"accounts\"]",
        ),
        move |ctx, _| {
            let s = s2.clone();
            Box::pin(async move {
                *s.lock().unwrap() = Some(ctx);
                Ok(())
            })
        },
    );
    let tk = kernel(mem.clone(), vec![other]).await;
    tk.enable("acme.reader").await.unwrap();
    let ctx = slot.lock().unwrap().clone().expect("acme.reader started");
    let w = ctx.trade_writer();
    let e = w.insert_import(1, 1, &[], &[]).await.unwrap_err();
    assert!(
        matches!(e.downcast_ref::<KernelError>(), Some(KernelError::PermissionDenied { permission, .. }) if permission == "write:trades")
    );
    assert!(w.add_manual_account("okx", "x").await.is_err());
    assert!(w.delete_import(1, 1).await.is_err());
    assert_eq!(mem.accounts.lock().unwrap().len(), 1);
    tk.flush_audit().await;
    let log = tk.audit_log(None, 50).await.unwrap();
    assert!(log
        .iter()
        .any(|e| !e.ok && e.plugin == "acme.reader" && e.permission == "write:trades"));
}

// ---------------------------------------------------------------------------------------------- large files

/// A generic file of `n` fills, opened and closed in pairs.
fn big_csv(n: usize) -> Vec<u8> {
    let mut s = String::with_capacity(n * 64);
    s.push_str("datetime,symbol,side,qty,price,fee,trade_id\n");
    let t0 = 1_735_689_600i64; // 2025-01-01
    for i in 0..n {
        let side = if i % 2 == 0 { "buy" } else { "sell" };
        let px = 100.0 + (i % 50) as f64 * 0.5;
        s.push_str(&format!(
            "{},COIN{}USDT,{side},1.5,{px},0.01,id{i}\n",
            t0 + i as i64 * 7,
            i / 2 % 40
        ));
    }
    s.into_bytes()
}

#[test]
fn large_files_stream_within_the_limits() {
    let file = big_csv(MAX_ROWS);
    assert!(file.len() < MAX_BYTES, "{} bytes", file.len());
    let t = Instant::now();
    let p = parse::parse(&file, &Options::default(), Depth::Check).unwrap();
    assert_eq!(p.rows, MAX_ROWS);
    assert_eq!(p.error_count, 0);
    // The check keeps no records beyond those FIFO needs, and a preview of 20 rows.
    assert_eq!(p.preview.len(), 20);
    assert!(p.records.is_empty());
    let p = parse::parse(&file, &Options::default(), Depth::Full).unwrap();
    assert_eq!(p.records.len(), MAX_ROWS);
    let secs = t.elapsed().as_secs_f64();
    assert!(secs < 60.0, "two passes over 200k rows took {secs:.1}s");
    // One row more is refused, as is a file over 20 MB.
    let over = big_csv(MAX_ROWS + 1);
    let e = parse::parse(&over, &Options::default(), Depth::Check).unwrap_err();
    assert!(format!("{e}").contains("more than"));
    assert!(parse::parse(
        &vec![b'x'; MAX_BYTES + 1],
        &Options::default(),
        Depth::Check
    )
    .is_err());
    // A stop after the first rows reads no further (the header pass).
    let mut seen = 0;
    parse::rows(&file, |_, _| {
        seen += 1;
        Ok(seen < 5)
    })
    .unwrap();
    assert_eq!(seen, 5);
}

#[test]
fn large_xlsx_streams_too() {
    let n = 50_000;
    let mut b = xlsx::Book::new();
    b.sheet(
        "Fills",
        &["datetime", "symbol", "side", "qty", "price"],
        (0..n).map(|i| {
            vec![
                Cell::Num(1_735_689_600_000.0 + i as f64 * 1000.0),
                Cell::text("BTCUSDT"),
                Cell::text(if i % 2 == 0 { "buy" } else { "sell" }),
                Cell::Num(0.1),
                Cell::Num(100_000.0 + i as f64),
            ]
        }),
    )
    .unwrap();
    let bytes = b.finish().unwrap();
    assert!(bytes.len() < MAX_BYTES);
    let p = parse::parse(&bytes, &Options::default(), Depth::Full).unwrap();
    assert_eq!(p.rows, n);
    assert_eq!(p.error_count, 0);
    // Every close made 1 × 0.1.
    let realized: f64 = fills(&p).iter().map(|f| f.realized).sum();
    assert!(close(realized, (n / 2) as f64 * 0.1));
}

#[tokio::test]
async fn a_large_import_end_to_end() {
    let mem = Mem::with_accounts(&[]);
    let tk = kernel(mem.clone(), vec![]).await;
    let n = 20_000;
    let file = big_csv(n);
    let (st, v) = send(
        &tk,
        "POST",
        &import_uri("big.csv", json!({"new_account": {"label": "big"}})),
        file.clone(),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["new_fills"], n);
    assert_eq!(v["trades"], n / 2);
    let (_, v) = send(
        &tk,
        "POST",
        &import_uri("big.csv", json!({"account": v["account"]})),
        file,
    )
    .await;
    assert_eq!(v["duplicates"], n);
}

#[test]
fn the_demo_sample_reads_with_one_marked_problem() {
    let file = std::fs::read(format!("{}/client/sample.csv", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let p = parse::parse(&file, &Options::default(), Depth::Full).unwrap();
    assert_eq!(p.format.map(|f| f.id), Some("binance_futures"));
    assert_eq!(p.rows, 48);
    assert_eq!(p.error_count, 1);
    assert_eq!(
        (p.errors[0].line, p.errors[0].field, p.errors[0].code),
        (16, Some("qty"), "bad_number")
    );
}
