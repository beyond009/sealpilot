//! `export.reports`: the owner's history out of the app, generated on this server and nowhere else.
//!
//! - **Exports** (CSV or XLSX, with filters): trades (one row per closed round trip, with the rules it broke and
//!   the note's tags) and fills (SealPilot's own fills file, [`sealpilot_plugin_io_common::native`], funding rows
//!   included). `import.csv` reads the fills file back as is, so an export imported into an empty database
//!   gives the same trades and statistics.
//! - **Yearly summary** per coin ([`tax`]): realised P&L, fees and funding, round trips netted as the app
//!   computes them, with a clear "not tax advice" note.
//! - **Yearly review** ([`review`]): a printable HTML page (equity curve, monthly P&L, rule-break costs, best
//!   and worst trades, journal highlights when the journal plugins are on).
//!
//! Routes (`/api/p/export.reports/`, the owner's session): `GET /years`, `GET /trades.csv|.xlsx`,
//! `GET /fills.csv|.xlsx`, `GET /tax`, `GET /tax.csv|.xlsx`, `GET /review`. Filters: `from`, `to` (local
//! `YYYY-MM-DD`, `to` inclusive), `account`, `inst`, `dir`, `outcome`, `tz` (minutes east of UTC), `lang`.

pub mod review;
pub mod tax;

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use sealpilot_core::history::{dir_name, tag_rules};
use sealpilot_core::query::{local_time, parse_date, TradeFilter};
use sealpilot_core::{RuleSettings, Trip};
use sealpilot_kernel::{
    BoxFuture, Ctx, FillRecord, IncomeRecord, Manifest, Plugin, Result, TradeQuery, MAX_ROWS,
};
use sealpilot_plugin_io_common::{native, write_csv, xlsx, Cell};
use serde::Deserialize;
use serde_json::{json, Value};

pub const ID: &str = "export.reports";

pub struct ExportPlugin;

sealpilot_kernel::builtin!(|| Box::new(ExportPlugin));

/// The plugin, for test kernels that list their plugins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(ExportPlugin)
}

impl Plugin for ExportPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let st = Arc::new(Exporter { ctx: ctx.clone() });
            ctx.route(
                Router::new()
                    .route("/years", get(years))
                    .route("/trades.csv", get(|s, q| trades(s, q, Kind::Csv)))
                    .route("/trades.xlsx", get(|s, q| trades(s, q, Kind::Xlsx)))
                    .route("/fills.csv", get(|s, q| fills(s, q, Kind::Csv)))
                    .route("/fills.xlsx", get(|s, q| fills(s, q, Kind::Xlsx)))
                    .route("/tax", get(tax_json))
                    .route("/tax.csv", get(|s, q| tax_file(s, q, Kind::Csv)))
                    .route("/tax.xlsx", get(|s, q| tax_file(s, q, Kind::Xlsx)))
                    .route("/review", get(review_page))
                    .with_state(st),
            )?;
            Ok(())
        })
    }
}

pub struct Exporter {
    ctx: Ctx,
}

pub struct Fail(StatusCode, String);

impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Fail {
        tracing::error!(plugin = ID, error = %format!("{e:#}"), "export");
        Fail(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into())
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Csv,
    Xlsx,
}

/// The query of every route.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Q {
    pub from: Option<String>,
    pub to: Option<String>,
    pub account: Option<i64>,
    pub inst: Option<String>,
    pub dir: Option<String>,
    pub outcome: Option<String>,
    pub tz: i32,
    pub year: Option<i64>,
    pub lang: Option<String>,
    /// Fills export: leave funding rows out (`0`).
    pub funding: Option<u8>,
}

impl Q {
    fn tz(&self) -> i32 {
        self.tz.clamp(-14 * 60, 14 * 60)
    }

    fn filter(&self) -> TradeFilter {
        TradeFilter {
            from: self.from.clone().filter(|s| !s.is_empty()),
            to: self.to.clone().filter(|s| !s.is_empty()),
            inst: self.inst.clone().filter(|s| !s.is_empty()),
            dir: self.dir.clone().filter(|s| !s.is_empty()),
            account_id: self.account,
            outcome: self.outcome.clone().filter(|s| !s.is_empty()),
            ..Default::default()
        }
    }

    /// The time window of `from` / `to` (local dates) in ms.
    fn window(&self) -> (Option<i64>, Option<i64>) {
        let tz = self.tz();
        (
            self.from.as_deref().and_then(|d| parse_date(d, tz)),
            self.to
                .as_deref()
                .and_then(|d| parse_date(d, tz))
                .map(|t| t + 86_400_000),
        )
    }
}

fn attachment(kind: Kind, stem: &str, csv: Vec<u8>, xlsx: Vec<u8>) -> Response {
    let (ct, ext, body) = match kind {
        Kind::Csv => ("text/csv; charset=utf-8", "csv", csv),
        Kind::Xlsx => (
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "xlsx",
            xlsx,
        ),
    };
    (
        [
            (header::CONTENT_TYPE, ct.to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{stem}.{ext}\""),
            ),
        ],
        body,
    )
        .into_response()
}

/// A sheet as a file of the asked kind.
fn sheet_file(
    kind: Kind,
    stem: &str,
    sheet: &str,
    header: &[&str],
    rows: Vec<Vec<Cell>>,
) -> std::result::Result<Response, Fail> {
    match kind {
        Kind::Csv => {
            let mut out = Vec::new();
            write_csv(&mut out, header, rows).map_err(anyhow::Error::from)?;
            Ok(attachment(kind, stem, out, Vec::new()))
        }
        Kind::Xlsx => {
            let mut b = xlsx::Book::new();
            b.sheet(sheet, header, rows)?;
            Ok(attachment(kind, stem, Vec::new(), b.finish()?))
        }
    }
}

// ------------------------------------------------------------------------------------------------ loading

const DAY: i64 = 86_400_000;

/// Rows of a time window, however many: a window that comes back full (the kernel's per-query cap) is split in
/// two and each half read again.
async fn paged<T, F, Fut>(from: i64, to: i64, read: &F) -> Result<Vec<T>>
where
    F: Fn(i64, i64) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<T>>>,
{
    let mut out = Vec::new();
    let mut stack = vec![(from, to)];
    while let Some((lo, hi)) = stack.pop() {
        let rows = read(lo, hi).await?;
        if rows.len() >= MAX_ROWS as usize && hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            stack.push((mid, hi));
            stack.push((lo, mid));
            continue;
        }
        out.extend(rows);
    }
    Ok(out)
}

impl Exporter {
    fn bounds(&self, from: Option<i64>, to: Option<i64>) -> (i64, i64) {
        (
            from.unwrap_or(0),
            to.unwrap_or_else(|| self.ctx.now_ms() + 366 * DAY),
        )
    }

    fn query(account: Option<i64>, lo: i64, hi: i64) -> TradeQuery {
        TradeQuery {
            accounts: account.into_iter().collect(),
            from_ms: Some(lo),
            to_ms: Some(hi),
            limit: Some(MAX_ROWS),
            ..Default::default()
        }
    }

    /// Closed trips (by close time), oldest open first.
    pub async fn trips(
        &self,
        account: Option<i64>,
        from: Option<i64>,
        to: Option<i64>,
    ) -> Result<Vec<(i64, Trip)>> {
        let (lo, hi) = self.bounds(from, to);
        let read = |a: i64, b: i64| async move {
            self.ctx
                .trades()
                .trips_json(Self::query(account, a, b))
                .await
        };
        let mut rows: Vec<(i64, Trip)> = paged(lo, hi, &read)
            .await?
            .into_iter()
            .filter_map(|(a, v)| serde_json::from_value::<Trip>(v).ok().map(|t| (a, t)))
            .collect();
        rows.sort_by(|a, b| a.1.opened_ms.cmp(&b.1.opened_ms).then(a.0.cmp(&b.0)));
        Ok(rows)
    }

    /// Fills (by execution time), oldest first.
    pub async fn fills(
        &self,
        account: Option<i64>,
        from: Option<i64>,
        to: Option<i64>,
    ) -> Result<Vec<FillRecord>> {
        let (lo, hi) = self.bounds(from, to);
        let read = |a: i64, b: i64| async move {
            self.ctx.trades().fills(Self::query(account, a, b)).await
        };
        let mut rows = paged(lo, hi, &read).await?;
        rows.sort_by(|a, b| {
            (a.ts, a.account, &a.inst, &a.trade_id).cmp(&(b.ts, b.account, &b.inst, &b.trade_id))
        });
        rows.dedup_by(|a, b| {
            a.account == b.account && a.inst == b.inst && a.trade_id == b.trade_id
        });
        Ok(rows)
    }

    /// Funding and fee rows (by payment time), oldest first.
    pub async fn income(
        &self,
        account: Option<i64>,
        from: Option<i64>,
        to: Option<i64>,
    ) -> Result<Vec<IncomeRecord>> {
        let (lo, hi) = self.bounds(from, to);
        let read = |a: i64, b: i64| async move {
            self.ctx.trades().income(Self::query(account, a, b)).await
        };
        let mut rows = paged(lo, hi, &read).await?;
        rows.sort_by(|a, b| {
            (a.ts, a.account, &a.inst, &a.tx_id).cmp(&(b.ts, b.account, &b.inst, &b.tx_id))
        });
        Ok(rows)
    }

    async fn rules(&self) -> RuleSettings {
        match self.ctx.journal().rules().await {
            Ok(v) => serde_json::from_value(v).unwrap_or_default(),
            Err(_) => RuleSettings::default(),
        }
    }

    /// id → (exchange, label).
    async fn accounts(&self) -> HashMap<i64, (String, String)> {
        match self.ctx.accounts().list().await {
            Ok(l) => l
                .into_iter()
                .map(|a| (a.id, (a.exchange, a.label)))
                .collect(),
            Err(_) => HashMap::new(),
        }
    }
}

// ------------------------------------------------------------------------------------------------ routes

async fn years(
    State(st): State<Arc<Exporter>>,
    Query(q): Query<Q>,
) -> std::result::Result<Json<Value>, Fail> {
    let trips = st.trips(q.account, None, None).await?;
    let tz = q.tz();
    let mut by: std::collections::BTreeMap<i64, (usize, f64)> = std::collections::BTreeMap::new();
    for (_, t) in &trips {
        let e = by.entry(review::year_of(t.closed_ms, tz)).or_default();
        e.0 += 1;
        e.1 += t.net;
    }
    let journal = st.ctx.journal().status();
    Ok(Json(json!({
        "years": by.iter().rev().map(|(y, (n, net))| json!({"year": y, "trades": n, "net": net})).collect::<Vec<_>>(),
        "trades": trips.len(),
        "journal": {"notes": journal.notes, "plans": journal.plans},
    })))
}

/// Header of the trades export.
pub const TRADE_COLUMNS: &[&str] = &[
    "account_id",
    "account",
    "exchange",
    "key",
    "inst",
    "base",
    "dir",
    "opened_local",
    "closed_local",
    "opened_ms",
    "closed_ms",
    "hold_hours",
    "entry_px",
    "exit_px",
    "max_qty",
    "notional_usd",
    "realised_usd",
    "fee_usd",
    "funding_usd",
    "net_usd",
    "liquidated",
    "carried",
    "rules_broken",
    "tags",
    "followed_plan",
    "note",
];

async fn trades(
    State(st): State<Arc<Exporter>>,
    Query(q): Query<Q>,
    kind: Kind,
) -> std::result::Result<Response, Fail> {
    let f = q.filter();
    f.check().map_err(|e| Fail(StatusCode::BAD_REQUEST, e))?;
    let tz = q.tz();
    let (from, to) = q.window();
    let trips = st.trips(q.account, from, to).await?;
    let rules = st.rules().await;
    let refs: Vec<&Trip> = trips.iter().map(|(_, t)| t).collect();
    let tags = tag_rules(&refs, &rules, tz);
    let accounts = st.accounts().await;
    let notes: HashMap<(i64, String), sealpilot_kernel::NoteRecord> = st
        .ctx
        .journal()
        .notes()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|n| ((n.account, n.key.clone()), n))
        .collect();
    let mut rows = Vec::new();
    for ((a, t), tg) in trips.iter().zip(&tags) {
        if !f.matches(*a, t, tg, tz) {
            continue;
        }
        let (ex, label) = accounts.get(a).cloned().unwrap_or_default();
        let note = notes.get(&(*a, t.key.clone()));
        rows.push(vec![
            Cell::Num(*a as f64),
            Cell::text(label),
            Cell::text(ex),
            Cell::text(&t.key),
            Cell::text(&t.inst),
            Cell::text(&t.base),
            Cell::text(dir_name(t.dir)),
            Cell::text(local_time(t.opened_ms, tz)),
            Cell::text(local_time(t.closed_ms, tz)),
            Cell::Num(t.opened_ms as f64),
            Cell::Num(t.closed_ms as f64),
            Cell::Num((t.hold_ms() as f64 / 36_000.0).round() / 100.0),
            Cell::Num(t.entry_px),
            Cell::Num(t.exit_px),
            Cell::Num(t.max_qty),
            Cell::Num(tax::round2(t.notional)),
            Cell::Num(t.gross),
            Cell::Num(t.fee),
            Cell::Num(t.funding),
            Cell::Num(t.net),
            Cell::text(if t.liquidated { "yes" } else { "" }),
            Cell::text(if t.carried { "yes" } else { "" }),
            Cell::text(tg.join(" ")),
            Cell::text(note.map(|n| n.tags.join(" ")).unwrap_or_default()),
            Cell::text(match note.and_then(|n| n.plan) {
                Some(true) => "yes",
                Some(false) => "no",
                None => "",
            }),
            Cell::text(note.map(|n| n.text.clone()).unwrap_or_default()),
        ]);
    }
    // Newest close first, as the trades page lists them.
    rows.reverse();
    sheet_file(kind, "sealpilot-trades", "Trades", TRADE_COLUMNS, rows)
}

fn utc(ms: i64) -> String {
    local_time(ms, 0) + &format!(":{:02}", ms.div_euclid(1000).rem_euclid(60))
}

/// The fills file rows ([`native::COLUMNS`]).
pub fn fill_rows(
    fills: &[FillRecord],
    income: &[IncomeRecord],
    accounts: &HashMap<i64, (String, String)>,
) -> Vec<Vec<Cell>> {
    let ex = |a: i64| accounts.get(&a).map(|x| x.0.clone()).unwrap_or_default();
    let mut rows: Vec<(i64, Vec<Cell>)> = Vec::with_capacity(fills.len() + income.len());
    for f in fills {
        rows.push((
            f.ts,
            vec![
                Cell::text(native::FILL),
                Cell::Num(f.account as f64),
                Cell::text(ex(f.account)),
                Cell::text(utc(f.ts)),
                Cell::Num(f.ts as f64),
                Cell::text(&f.inst),
                Cell::text(match f.side {
                    sealpilot_kernel::events::Side::Buy => "buy",
                    sealpilot_kernel::events::Side::Sell => "sell",
                }),
                Cell::text(&f.pos_side),
                Cell::Num(f.px),
                Cell::Num(f.qty),
                Cell::Num(f.fee),
                Cell::Num(f.realized),
                Cell::Empty,
                Cell::text(if f.maker { "maker" } else { "taker" }),
                Cell::text(&f.trade_id),
                Cell::text(&f.order_id),
            ],
        ));
    }
    for i in income {
        rows.push((
            i.ts,
            vec![
                Cell::text(&i.kind),
                Cell::Num(i.account as f64),
                Cell::text(ex(i.account)),
                Cell::text(utc(i.ts)),
                Cell::Num(i.ts as f64),
                Cell::text(&i.inst),
                Cell::Empty,
                Cell::Empty,
                Cell::Empty,
                Cell::Empty,
                Cell::Empty,
                Cell::Empty,
                Cell::Num(i.amount),
                Cell::Empty,
                Cell::text(&i.tx_id),
                Cell::Empty,
            ],
        ));
    }
    rows.sort_by_key(|r| r.0);
    rows.into_iter().map(|r| r.1).collect()
}

async fn fills(
    State(st): State<Arc<Exporter>>,
    Query(q): Query<Q>,
    kind: Kind,
) -> std::result::Result<Response, Fail> {
    let (from, to) = q.window();
    let inst = q
        .inst
        .clone()
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_uppercase());
    let keep = |i: &str| {
        inst.as_ref().is_none_or(|want| {
            let u = i.to_uppercase();
            sealpilot_core::trips::base_of(&u) == *want || u.contains(want.as_str())
        })
    };
    let mut fl = st.fills(q.account, from, to).await?;
    fl.retain(|f| keep(&f.inst));
    let mut inc = if q.funding == Some(0) {
        Vec::new()
    } else {
        st.income(q.account, from, to).await?
    };
    inc.retain(|i| keep(&i.inst));
    let accounts = st.accounts().await;
    let rows = fill_rows(&fl, &inc, &accounts);
    sheet_file(kind, "sealpilot-fills", "Fills", native::COLUMNS, rows)
}

async fn year_summary(st: &Exporter, q: &Q) -> Result<(tax::Summary, Vec<(i64, Trip)>)> {
    let tz = q.tz();
    let year = q
        .year
        .unwrap_or_else(|| review::year_of(st.ctx.now_ms(), tz));
    let (from, to) = tax::year_bounds(year, tz);
    // Trips are read with a margin, so funding inside a trip that crosses the year's edge is placed right.
    let trips = st
        .trips(q.account, Some(from - 90 * DAY), Some(to + 90 * DAY))
        .await?;
    let income = st.income(q.account, Some(from), Some(to)).await?;
    let s = tax::summary(year, tz, &trips, &income);
    let in_year = trips
        .into_iter()
        .filter(|(_, t)| t.closed_ms >= from && t.closed_ms < to)
        .collect();
    Ok((s, in_year))
}

async fn tax_json(
    State(st): State<Arc<Exporter>>,
    Query(q): Query<Q>,
) -> std::result::Result<Json<Value>, Fail> {
    let (s, _) = year_summary(&st, &q).await?;
    Ok(Json(json!(s)))
}

async fn tax_file(
    State(st): State<Arc<Exporter>>,
    Query(q): Query<Q>,
    kind: Kind,
) -> std::result::Result<Response, Fail> {
    let (s, _) = year_summary(&st, &q).await?;
    let mut rows = tax::rows(&s);
    rows.push(vec![]);
    rows.push(vec![
        Cell::text("funding_outside_closed_trades_usd"),
        Cell::Num(tax::round2(s.unattached_funding)),
    ]);
    rows.push(vec![Cell::text(
        "Round trips netted as SealPilot computes them, dated by close in the chosen time zone. Not tax advice.",
    )]);
    sheet_file(
        kind,
        &format!("sealpilot-{}-summary", s.year),
        &format!("{}", s.year),
        tax::COLUMNS,
        rows,
    )
}

async fn review_page(
    State(st): State<Arc<Exporter>>,
    Query(q): Query<Q>,
) -> std::result::Result<Response, Fail> {
    let tz = q.tz();
    let (s, trips) = year_summary(&st, &q).await?;
    let rules = st.rules().await;
    let status = st.ctx.journal().status();
    let notes = if status.notes {
        Some(st.ctx.journal().notes().await.unwrap_or_default())
    } else {
        None
    };
    let plans = if status.plans {
        let all = st.ctx.journal().plans().await.unwrap_or_default();
        Some(
            all.iter()
                .filter(|p| p.opened_ms >= s.from_ms && p.opened_ms < s.to_ms)
                .count(),
        )
    } else {
        None
    };
    let lang = q.lang.as_deref().unwrap_or("en");
    let scope = match q.account {
        Some(a) => st
            .accounts()
            .await
            .get(&a)
            .map(|x| x.1.clone())
            .unwrap_or_else(|| format!("#{a}")),
        None => if lang == "zh" {
            "全部账户"
        } else {
            "All accounts"
        }
        .to_string(),
    };
    let html = review::render(&review::Input {
        year: s.year,
        tz,
        lang,
        generated_ms: st.ctx.now_ms(),
        scope,
        trips: &trips,
        rules: &rules,
        notes: notes.as_deref(),
        plans,
        tax: &s,
    });
    Ok(Html(html).into_response())
}

#[cfg(test)]
mod tests;
