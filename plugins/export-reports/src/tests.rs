use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::Request;
use sealpilot_core::Dir;
use sealpilot_kernel::events::Side;
use sealpilot_kernel::stores::{AccountInfo, AccountStore, LivePosition, TradeStore, TripRecord};
use sealpilot_kernel::testing::{test_kernel, TestKernel};
use sealpilot_kernel::FillQuery;
use tower::ServiceExt;

use super::*;

const DAY: i64 = 86_400_000;
/// 2025-01-01 00:00 UTC.
const Y2025: i64 = 1_735_689_600_000;

fn trip(
    key: &str,
    base: &str,
    opened: i64,
    closed: i64,
    gross: f64,
    fee: f64,
    funding: f64,
) -> Trip {
    Trip {
        key: key.into(),
        inst: format!("{base}USDT"),
        base: base.into(),
        dir: Dir::Long,
        opened_ms: opened,
        closed_ms: closed,
        entry_px: 100.0,
        exit_px: 101.0,
        max_qty: 1.0,
        notional: 100.0,
        gross,
        fee,
        funding,
        net: gross + fee + funding,
        liquidated: false,
        carried: false,
        leverage: None,
        facts: None,
    }
}

#[derive(Default)]
struct Store {
    trips: Vec<(i64, Trip)>,
    fills: Vec<FillRecord>,
    income: Vec<IncomeRecord>,
}

#[async_trait]
impl TradeStore for Store {
    async fn trips(&self, q: &TradeQuery) -> Result<Vec<TripRecord>> {
        let mut v: Vec<TripRecord> = self
            .trips
            .iter()
            .filter(|(a, t)| q.matches(*a, &t.inst, &t.base, None, t.closed_ms))
            .map(|(a, t)| TripRecord {
                account: *a,
                account_label: String::new(),
                trip: serde_json::from_value(serde_json::to_value(t).unwrap()).unwrap(),
                adds: None,
            })
            .collect();
        v.sort_by_key(|r| std::cmp::Reverse(r.trip.closed_ms));
        v.truncate(q.cap());
        Ok(v)
    }
    async fn trips_json(&self, q: &TradeQuery) -> Result<Vec<(i64, Value)>> {
        let mut v: Vec<(i64, &Trip)> = self
            .trips
            .iter()
            .filter(|(a, t)| q.matches(*a, &t.inst, &t.base, None, t.closed_ms))
            .map(|(a, t)| (*a, t))
            .collect();
        v.sort_by_key(|x| x.1.opened_ms);
        if v.len() > q.cap() {
            v.drain(..v.len() - q.cap());
        }
        Ok(v.into_iter()
            .map(|(a, t)| (a, serde_json::to_value(t).unwrap()))
            .collect())
    }
    async fn fills(&self, q: &FillQuery) -> Result<Vec<FillRecord>> {
        let mut v: Vec<FillRecord> = self
            .fills
            .iter()
            .filter(|f| q.matches(f.account, &f.inst, "", None, f.ts))
            .cloned()
            .collect();
        v.sort_by_key(|f| std::cmp::Reverse(f.ts));
        v.truncate(q.cap());
        Ok(v)
    }
    async fn income(&self, q: &TradeQuery) -> Result<Vec<IncomeRecord>> {
        let mut v: Vec<IncomeRecord> = self
            .income
            .iter()
            .filter(|i| q.matches(i.account, &i.inst, "", None, i.ts))
            .cloned()
            .collect();
        v.sort_by_key(|i| std::cmp::Reverse(i.ts));
        v.truncate(q.cap());
        Ok(v)
    }
    async fn live(&self, _: &[i64]) -> Result<Vec<LivePosition>> {
        Ok(vec![])
    }
}

struct Accounts;

#[async_trait]
impl AccountStore for Accounts {
    async fn accounts(&self) -> Result<Vec<AccountInfo>> {
        Ok(vec![
            AccountInfo {
                id: 1,
                exchange: "binance".into(),
                kind: "binance_um".into(),
                label: "Main".into(),
            },
            AccountInfo {
                id: 2,
                exchange: "okx".into(),
                kind: "okx".into(),
                label: "Second".into(),
            },
        ])
    }
}

fn fill(account: i64, id: &str, ts: i64, side: Side) -> FillRecord {
    FillRecord {
        account,
        account_label: String::new(),
        inst: "BTCUSDT".into(),
        ts,
        side,
        pos_side: "both".into(),
        px: 100.0,
        qty: 1.0,
        fee: -0.1,
        realized: if side == Side::Sell { 1.0 } else { 0.0 },
        maker: false,
        trade_id: id.into(),
        order_id: id.into(),
    }
}

fn sample() -> Store {
    let h = 3_600_000;
    Store {
        trips: vec![
            (
                1,
                trip(
                    "a",
                    "BTC",
                    Y2025 + 10 * DAY,
                    Y2025 + 10 * DAY + h,
                    120.0,
                    -2.0,
                    -1.0,
                ),
            ),
            (
                1,
                trip(
                    "b",
                    "BTC",
                    Y2025 + 40 * DAY,
                    Y2025 + 40 * DAY + h,
                    -60.0,
                    -1.0,
                    0.0,
                ),
            ),
            (
                2,
                trip(
                    "c",
                    "ETH",
                    Y2025 + 70 * DAY,
                    Y2025 + 71 * DAY,
                    30.0,
                    -0.5,
                    0.5,
                ),
            ),
            // Closed in 2024.
            (
                1,
                trip(
                    "d",
                    "SOL",
                    Y2025 - 20 * DAY,
                    Y2025 - 19 * DAY,
                    10.0,
                    0.0,
                    0.0,
                ),
            ),
        ],
        fills: vec![
            fill(1, "f1", Y2025 + 10 * DAY, Side::Buy),
            fill(1, "f2", Y2025 + 10 * DAY + h, Side::Sell),
        ],
        income: vec![
            // Inside trip a.
            IncomeRecord {
                account: 1,
                ts: Y2025 + 10 * DAY + 1000,
                kind: "funding".into(),
                inst: "BTCUSDT".into(),
                amount: -1.0,
                tx_id: "x1".into(),
            },
            // Outside every trip.
            IncomeRecord {
                account: 1,
                ts: Y2025 + 200 * DAY,
                kind: "funding".into(),
                inst: "BTCUSDT".into(),
                amount: -0.75,
                tx_id: "x2".into(),
            },
        ],
    }
}

async fn kernel(store: Store) -> TestKernel {
    test_kernel()
        .plugin(plugin())
        .trades(Arc::new(store))
        .accounts(Arc::new(Accounts))
        .start()
        .await
        .unwrap()
}

async fn get(tk: &TestKernel, uri: &str) -> (StatusCode, String, Vec<u8>) {
    let res = tk
        .router()
        .oneshot(
            Request::builder()
                .uri(format!("/api/p/{ID}{uri}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let st = res.status();
    let ct = res
        .headers()
        .get(header::CONTENT_TYPE)
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    (
        st,
        ct,
        axum::body::to_bytes(res.into_body(), 64 << 20)
            .await
            .unwrap()
            .to_vec(),
    )
}

fn csv_rows(bytes: &[u8]) -> Vec<Vec<String>> {
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let text = text.trim_start_matches('\u{feff}');
    csv_lines(text)
}

fn csv_lines(text: &str) -> Vec<Vec<String>> {
    // The exports quote only cells with commas or quotes; the test data has none.
    text.lines()
        .map(|l| l.split(',').map(str::to_string).collect())
        .collect()
}

#[tokio::test]
async fn trades_export_with_filters() {
    let tk = kernel(sample()).await;
    let (st, ct, body) = get(&tk, "/trades.csv").await;
    assert_eq!(st, StatusCode::OK);
    assert!(ct.starts_with("text/csv"));
    let rows = csv_rows(&body);
    assert_eq!(rows[0], TRADE_COLUMNS);
    assert_eq!(rows.len(), 5);
    // Newest close first; labels name the account.
    assert_eq!(rows[1][3], "c");
    assert_eq!(rows[1][1], "Second");
    let (_, _, body) = get(&tk, "/trades.csv?from=2025-01-01&to=2025-12-31&outcome=win").await;
    let keys: Vec<String> = csv_rows(&body)[1..].iter().map(|r| r[3].clone()).collect();
    assert_eq!(keys, vec!["c", "a"]);
    let (_, _, body) = get(&tk, "/trades.csv?account=1&inst=btc").await;
    assert_eq!(csv_rows(&body).len(), 3);
    let (st, _, _) = get(&tk, "/trades.csv?from=yesterday").await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // XLSX: the same rows.
    let (st, ct, body) = get(&tk, "/trades.xlsx?account=1").await;
    assert_eq!(st, StatusCode::OK);
    assert!(ct.contains("spreadsheetml"));
    let mut n = 0;
    xlsx::for_each_row(&body, |_, _| {
        n += 1;
        Ok(true)
    })
    .unwrap();
    assert_eq!(n, 4);
}

#[tokio::test]
async fn fills_export_is_the_native_file_with_funding() {
    let tk = kernel(sample()).await;
    let (st, _, body) = get(&tk, "/fills.csv").await;
    assert_eq!(st, StatusCode::OK);
    let rows = csv_rows(&body);
    assert_eq!(rows[0], native::COLUMNS);
    let types: Vec<&str> = rows[1..].iter().map(|r| r[0].as_str()).collect();
    assert_eq!(types, vec!["fill", "funding", "fill", "funding"]);
    assert_eq!(rows[1][2], "binance");
    assert_eq!(rows[2][native::col("amount_usd")], "-1");
    let (_, _, body) = get(&tk, "/fills.csv?funding=0").await;
    assert_eq!(csv_rows(&body).len(), 3);
    let (_, _, body) = get(&tk, "/fills.csv?inst=ETH").await;
    assert_eq!(csv_rows(&body).len(), 1);
}

#[tokio::test]
async fn exports_page_past_the_per_query_cap() {
    let n = MAX_ROWS as usize * 2 + 500;
    let store = Store {
        fills: (0..n)
            .map(|i| {
                fill(
                    1,
                    &format!("t{i}"),
                    Y2025 + i as i64 * 1000,
                    if i % 2 == 0 { Side::Buy } else { Side::Sell },
                )
            })
            .collect(),
        ..Default::default()
    };
    let tk = kernel(store).await;
    let (_, _, body) = get(&tk, "/fills.csv?funding=0").await;
    assert_eq!(csv_rows(&body).len(), n + 1);
}

#[tokio::test]
async fn yearly_summary_per_coin() {
    let tk = kernel(sample()).await;
    let (st, _, body) = get(&tk, "/tax?year=2025&tz=0").await;
    assert_eq!(st, StatusCode::OK);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"]["trades"], 3);
    assert_eq!(v["assets"][0]["asset"], "BTC");
    assert_eq!(v["assets"][0]["trades"], 2);
    assert!((v["assets"][0]["realised"].as_f64().unwrap() - 60.0).abs() < 1e-9);
    assert!((v["assets"][0]["fees"].as_f64().unwrap() + 3.0).abs() < 1e-9);
    assert!((v["total"]["net"].as_f64().unwrap() - 86.0).abs() < 1e-9);
    // Funding outside every closed trade is reported apart.
    assert!((v["unattached_funding"].as_f64().unwrap() + 0.75).abs() < 1e-9);
    let (_, _, body) = get(&tk, "/tax.csv?year=2025").await;
    let text = String::from_utf8(body).unwrap();
    assert!(text.contains("TOTAL,3,"));
    assert!(text.contains("Not tax advice"));
    // The SOL trade closed in 2024.
    let (_, _, body) = get(&tk, "/tax?year=2024").await;
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"]["trades"], 1);
    // Years with trades.
    let (_, _, body) = get(&tk, "/years").await;
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["years"][0]["year"], 2025);
    assert_eq!(v["years"][1]["year"], 2024);
}

#[tokio::test]
async fn yearly_review_is_a_self_contained_printable_page() {
    let tk = kernel(sample()).await;
    let (st, ct, body) = get(&tk, "/review?year=2025&lang=en").await;
    assert_eq!(st, StatusCode::OK);
    assert!(ct.starts_with("text/html"));
    let html = String::from_utf8(body).unwrap();
    for want in [
        "2025 trading review",
        "Equity curve",
        "Monthly P&amp;L",
        "What broken rules cost",
        "Best trades",
        "Worst trades",
        "By coin",
        "not tax advice",
        "@page",
        "<svg",
    ] {
        assert!(html.contains(want), "{want}");
    }
    // Nothing runs and nothing is fetched.
    assert!(!html.contains("<script"));
    assert!(!html.contains("http://") && !html.contains("src="));
    // The journal plugins are off: no journal section.
    assert!(!html.contains("Journal highlights"));
    let (_, _, body) = get(&tk, "/review?year=2025&lang=zh").await;
    let html = String::from_utf8(body).unwrap();
    assert!(html.contains("年度交易回顾") && html.contains("不构成税务建议"));
    let (_, _, body) = get(&tk, "/review?year=2019&lang=en").await;
    assert!(String::from_utf8(body)
        .unwrap()
        .contains("No trade closed in this year."));
}

#[test]
fn review_lists_journal_highlights_when_there_are_notes() {
    let s = sample();
    let trips: Vec<(i64, Trip)> = s.trips[..3].to_vec();
    let notes = vec![
        sealpilot_kernel::NoteRecord {
            account: 1,
            key: "a".into(),
            text: "Waited for the retest <b>".into(),
            tags: vec!["breakout".into()],
            plan: Some(true),
            stop: None,
        },
        sealpilot_kernel::NoteRecord {
            account: 1,
            key: "b".into(),
            text: "Chased it".into(),
            tags: vec!["fomo".into(), "breakout".into()],
            plan: Some(false),
            stop: None,
        },
    ];
    let summary = tax::summary(2025, 0, &trips, &[]);
    let html = review::render(&review::Input {
        year: 2025,
        tz: 0,
        lang: "en",
        generated_ms: Y2025 + 300 * DAY,
        scope: "All accounts".into(),
        trips: &trips,
        rules: &RuleSettings::default(),
        notes: Some(&notes),
        plans: Some(3),
        tax: &summary,
    });
    assert!(html.contains("Journal highlights"));
    assert!(html.contains("#breakout"));
    assert!(
        html.contains("Waited for the retest &lt;b&gt;"),
        "notes are escaped"
    );
    assert!(html.contains("3 position plans"));
}

#[test]
fn a_full_year_review_in_both_languages() {
    // 140 trades over 2025 on four coins, some long holds and large losses (broken rules), funding on a few.
    let coins = ["BTC", "ETH", "SOL", "DOGE"];
    let trips: Vec<(i64, Trip)> = (0..140i64)
        .map(|i| {
            let opened = Y2025 + i * 2 * DAY + (i % 5) * 3_600_000;
            let hours = if i % 17 == 0 { 40 } else { 2 + i % 9 };
            let gross =
                ((i * 37 % 23) as f64 - 9.5) * 12.0 + if i % 29 == 0 { -420.0 } else { 0.0 };
            let mut t = trip(
                &format!("t{i}"),
                coins[(i % 4) as usize],
                opened,
                opened + hours * 3_600_000,
                gross,
                -1.8 - (i % 3) as f64,
                if i % 6 == 0 { -0.7 } else { 0.0 },
            );
            t.dir = if i % 3 == 0 { Dir::Short } else { Dir::Long };
            (1 + i % 2, t)
        })
        .collect();
    let notes: Vec<sealpilot_kernel::NoteRecord> = (0..140)
        .step_by(7)
        .map(|i| sealpilot_kernel::NoteRecord {
            account: 1 + (i as i64) % 2,
            key: format!("t{i}"),
            text: [
                "Clean retest of the range high, stop under the wick.",
                "Chased the breakout without a stop.",
                "Held a loser into the close hoping it would come back.",
            ][i % 3]
                .into(),
            tags: vec![["plan", "chase", "hope"][i % 3].into()],
            plan: Some(i % 3 == 0),
            stop: None,
        })
        .collect();
    let summary = tax::summary(2025, 480, &trips, &[]);
    let rules = RuleSettings::default();
    for lang in ["en", "zh"] {
        let html = review::render(&review::Input {
            year: 2025,
            tz: 480,
            lang,
            generated_ms: Y2025 + 360 * DAY,
            scope: if lang == "zh" {
                "全部账户".into()
            } else {
                "All accounts".into()
            },
            trips: &trips,
            rules: &rules,
            notes: Some(&notes),
            plans: Some(12),
            tax: &summary,
        });
        assert!(html.contains("<svg") && !html.contains("<script"));
        assert!(html.contains(if lang == "zh" {
            "不构成税务建议"
        } else {
            "not tax advice"
        }));
        // SP_REVIEW_OUT=<dir>: keep the page to look at (screenshots).
        if let Ok(dir) = std::env::var("SP_REVIEW_OUT") {
            std::fs::write(format!("{dir}/review-{lang}.html"), &html).unwrap();
        }
    }
}
