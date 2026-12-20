//! `import.csv`: trade history from files, for owners without an API key or with history the API no longer
//! serves.
//!
//! - The browser part (slot `nav.page`, key `import`) uploads a CSV or XLSX file. Known layouts are detected
//!   ([`formats`]: OKX, Binance futures / spot / funding, Bybit, Gate, Bitget, SealPilot's own fills file, and a
//!   generic trade-journal layout); an unknown one is mapped column by column. A preview shows the first rows
//!   with the cells that cannot be read.
//! - Rows are de-duplicated against what the account already holds and within the file ([`dedupe`]): by the
//!   exchange's trade id where there is one, else by a hash of time (to the second), symbol, side, quantity and
//!   price. Rows without an id get that hash as their id, so importing the same file again finds every row
//!   stored and changes nothing.
//! - The rows go into an existing account or a new manual account (kind `manual`: no key, never synced, never
//!   key-checked), through `ctx.trade_writer()` (`write:trades`, which the kernel allows only for the official
//!   `sync.history` and `import.csv`). Trades are then rebuilt as `sync.history` rebuilds them
//!   ([`sealpilot_plugin_sync_history::store_trips`]).
//! - Every import is listed with its counts and can be undone: exactly the rows it added are deleted (the store
//!   marks them with the import's id) and trades are rebuilt again.
//! - Limits: 20 MB per file, 200 000 rows; the file is parsed row by row, never held as a table.
//!
//! Routes (`/api/p/import.csv/`, the owner's session): `GET /formats`, `GET /template.csv`,
//! `POST /preview?name=&opts=`, `POST /import?name=&opts=` (the file is the request body), `GET /imports`,
//! `DELETE /imports/{id}`.

pub mod dedupe;
pub mod formats;
pub mod parse;

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use sealpilot_kernel::exchange::HistoryBatch;
use sealpilot_kernel::{BoxFuture, Ctx, Manifest, Migration, Plugin, Result, MANUAL_KIND};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use formats::{Field, FORMATS};
use parse::{Depth, Options, Parsed, MAX_BYTES, MAX_ROWS};

pub const ID: &str = "import.csv";
/// The trips source of trades rebuilt from imported fills on an account whose exchange reports its own trades
/// (OKX, Gate).
pub const IMPORT_SOURCE: &str = "import";

pub struct ImportPlugin;

sealpilot_kernel::builtin!(|| Box::new(ImportPlugin));

/// The plugin, for test kernels that list their plugins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(ImportPlugin)
}

fn migrations(prefix: &str) -> Vec<Migration> {
    vec![Migration::new(
        1,
        "imports",
        format!(
            "CREATE TABLE {prefix}imports (\n\
             id INTEGER PRIMARY KEY,\n\
             account_id INTEGER NOT NULL,\n\
             created_account INTEGER NOT NULL DEFAULT 0,\n\
             file_name TEXT NOT NULL,\n\
             format TEXT NOT NULL,\n\
             file_kind TEXT NOT NULL,\n\
             rows INTEGER NOT NULL,\n\
             new_fills INTEGER NOT NULL DEFAULT 0,\n\
             new_income INTEGER NOT NULL DEFAULT 0,\n\
             duplicates INTEGER NOT NULL DEFAULT 0,\n\
             errors INTEGER NOT NULL DEFAULT 0,\n\
             skipped INTEGER NOT NULL DEFAULT 0,\n\
             first_ms INTEGER,\n\
             last_ms INTEGER,\n\
             status TEXT NOT NULL,\n\
             created_at INTEGER NOT NULL,\n\
             undone_at INTEGER\n\
             );\n\
             CREATE INDEX {prefix}imports_account ON {prefix}imports (account_id);"
        ),
    )
    .with_down(format!("DROP TABLE {prefix}imports;"))]
}

impl Plugin for ImportPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            ctx.db().migrate(&migrations(ctx.db().prefix())).await?;
            let st = Arc::new(Importer {
                ctx: ctx.clone(),
                lock: tokio::sync::Mutex::new(()),
            });
            ctx.route(
                Router::new()
                    .route("/formats", get(list_formats))
                    .route("/template.csv", get(template))
                    .route("/preview", post(preview))
                    .route("/import", post(import))
                    .route("/imports", get(list_imports))
                    .route("/imports/{id}", delete(undo))
                    .with_state(st),
            )?;
            Ok(())
        })
    }
}

/// The plugin's state: one import or undo at a time (they rebuild the same trades).
pub struct Importer {
    ctx: Ctx,
    lock: tokio::sync::Mutex<()>,
}

/// A refusal or failure as the app's API answers it: `{"error": …}` (and `details`).
pub struct Fail(StatusCode, String, Option<Value>);

impl Fail {
    fn bad(msg: impl Into<String>) -> Fail {
        Fail(StatusCode::BAD_REQUEST, msg.into(), None)
    }
}

impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Fail {
        tracing::error!(plugin = ID, error = %format!("{e:#}"), "import");
        Fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal error".into(),
            None,
        )
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        let mut body = json!({"error": self.1});
        if let Some(d) = self.2 {
            body["details"] = d;
        }
        (self.0, Json(body)).into_response()
    }
}

type Res<T> = std::result::Result<Json<T>, Fail>;

// ------------------------------------------------------------------------------------------------ formats

async fn list_formats() -> Json<Value> {
    Json(json!({
        "formats": FORMATS.iter().map(|f| json!({
            "id": f.id, "name": f.name, "venue": f.venue, "contracts": f.contracts,
            "rows": f.rows,
            "fields": f.aliases.iter().map(|(fd, _)| fd.id()).collect::<Vec<_>>(),
            "required": f.required.iter().map(|fd| fd.id()).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "fields": Field::ALL.iter().map(|f| f.id()).collect::<Vec<_>>(),
        "max_bytes": MAX_BYTES,
        "max_rows": MAX_ROWS,
    }))
}

/// The generic layout as an empty file with two example rows.
pub const TEMPLATE: &str = "\u{feff}date,time,symbol,side,qty,price,fee,fee_currency,trade_id\r\n\
2025-03-01,09:30:00,BTCUSDT,buy,0.01,84250.5,0.42,USDT,\r\n\
2025-03-01,14:05:12,BTCUSDT,sell,0.01,85120,0.43,USDT,\r\n";

async fn template() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"sealpilot-import-template.csv\"",
            ),
        ],
        TEMPLATE,
    )
        .into_response()
}

// ------------------------------------------------------------------------------------------------ upload

#[derive(Debug, Deserialize, Default)]
pub struct UploadQuery {
    #[serde(default)]
    pub name: Option<String>,
    /// JSON: [`Options`] for a preview, [`ImportOptions`] for an import.
    #[serde(default)]
    pub opts: Option<String>,
}

/// A new manual account for the import.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct NewAccount {
    /// Shown as this exchange (`okx`, `binance`, …, `other`).
    #[serde(default)]
    pub exchange: Option<String>,
    pub label: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ImportOptions {
    #[serde(flatten)]
    pub parse: Options,
    /// An existing account to add the rows to.
    pub account: Option<i64>,
    /// Or a new manual account.
    pub new_account: Option<NewAccount>,
    /// Import the rows that can be read and leave out the rest (otherwise any wrong row stops the import).
    pub skip_errors: bool,
}

async fn body_bytes(headers: &HeaderMap, body: Body) -> std::result::Result<Vec<u8>, Fail> {
    let too_big = || {
        Fail(
            StatusCode::PAYLOAD_TOO_LARGE,
            "the file is larger than 20 MB".into(),
            None,
        )
    };
    if headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok())
        .is_some_and(|n| n > MAX_BYTES)
    {
        return Err(too_big());
    }
    let b = axum::body::to_bytes(body, MAX_BYTES)
        .await
        .map_err(|_| too_big())?;
    if b.is_empty() {
        return Err(Fail::bad("the file is empty"));
    }
    Ok(b.to_vec())
}

fn file_name(q: &UploadQuery) -> String {
    let n = q.name.clone().unwrap_or_else(|| "upload".into());
    let n = n.rsplit(['/', '\\']).next().unwrap_or("upload").trim();
    let n: String = n.chars().filter(|c| !c.is_control()).take(120).collect();
    if n.is_empty() {
        "upload".into()
    } else {
        n
    }
}

/// Parses on a blocking thread (a large file takes a moment of CPU).
async fn parse_file(
    bytes: Vec<u8>,
    opts: Options,
    depth: Depth,
) -> std::result::Result<Parsed, Fail> {
    tokio::task::spawn_blocking(move || parse::parse(&bytes, &opts, depth))
        .await
        .map_err(|e| Fail::from(anyhow::anyhow!("parse task: {e}")))?
        .map_err(|e| {
            let msg = format!("{e:#}");
            if msg.contains("more than") {
                Fail(StatusCode::PAYLOAD_TOO_LARGE, msg, None)
            } else {
                Fail::bad(msg)
            }
        })
}

fn mapping_json(p: &Parsed) -> Value {
    Value::Object(
        p.mapping
            .iter()
            .map(|(f, i)| (f.id().to_string(), json!(i)))
            .collect(),
    )
}

fn span(p: &Parsed) -> (Option<i64>, Option<i64>) {
    let ts = |r: &parse::Record| match r {
        parse::Record::Fill(f) => f.ts,
        parse::Record::Income(i) => i.ts,
    };
    let it = p
        .records
        .iter()
        .map(|(_, r)| ts(r))
        .chain(p.preview.iter().filter_map(|r| r.record.as_ref().map(ts)));
    let (mut lo, mut hi) = (None::<i64>, None::<i64>);
    for t in it {
        lo = Some(lo.map_or(t, |x| x.min(t)));
        hi = Some(hi.map_or(t, |x| x.max(t)));
    }
    (lo, hi)
}

async fn preview(
    State(_st): State<Arc<Importer>>,
    Query(q): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> Res<Value> {
    let opts: Options = match &q.opts {
        Some(s) if !s.trim().is_empty() => {
            serde_json::from_str(s).map_err(|e| Fail::bad(format!("options: {e}")))?
        }
        _ => Options::default(),
    };
    let bytes = body_bytes(&headers, body).await?;
    let size = bytes.len();
    let p = parse_file(bytes, opts, Depth::Check).await?;
    let (first, last) = span(&p);
    let needs_mapping = p.mapping.is_empty();
    Ok(Json(json!({
        "name": file_name(&q),
        "size": size,
        "kind": p.kind,
        "format": p.format.map(|f| json!({"id": f.id, "name": f.name, "venue": f.venue, "contracts": f.contracts})),
        "needs_mapping": needs_mapping,
        "header_row": p.header_row,
        "headers": p.header,
        "mapping": mapping_json(&p),
        "tz_offset_min": p.tz_offset_min,
        "rows": p.preview,
        "total": p.rows,
        "errors": p.error_count,
        "error_rows": p.errors,
        "skipped": p.skipped,
        "symbols": p.symbols,
        "unpriced_fees": p.unpriced_fees,
        "computed_realized": p.computed_realized,
        "first_ms": first,
        "last_ms": last,
    })))
}

/// The result of an import (also what the tests read).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ImportResult {
    /// The import's id in the history; `None` when nothing was new (nothing was recorded).
    pub import_id: Option<i64>,
    pub account: i64,
    pub created_account: bool,
    pub rows: usize,
    pub new_fills: usize,
    pub new_income: usize,
    pub duplicates: usize,
    pub errors: usize,
    pub skipped: usize,
    pub trades: usize,
}

async fn import(
    State(st): State<Arc<Importer>>,
    Query(q): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> Res<ImportResult> {
    let opts: ImportOptions = match &q.opts {
        Some(s) if !s.trim().is_empty() => {
            serde_json::from_str(s).map_err(|e| Fail::bad(format!("options: {e}")))?
        }
        _ => ImportOptions::default(),
    };
    let bytes = body_bytes(&headers, body).await?;
    let name = file_name(&q);
    Ok(Json(st.run_import(&name, bytes, opts).await?))
}

impl Importer {
    /// The account's kind, if the account exists and has history (not a half-added one).
    async fn kind_of(&self, account: i64) -> std::result::Result<String, Fail> {
        let list = self.ctx.accounts().list().await?;
        list.into_iter()
            .find(|a| a.id == account && a.kind != "pending")
            .map(|a| a.kind)
            .ok_or_else(|| Fail(StatusCode::NOT_FOUND, "no such account".into(), None))
    }

    /// Imports one file (the body of `POST /import`).
    pub async fn run_import(
        &self,
        name: &str,
        bytes: Vec<u8>,
        opts: ImportOptions,
    ) -> std::result::Result<ImportResult, Fail> {
        let _g = self.lock.lock().await;
        // Where the rows go, checked before the file is read.
        let target = match (&opts.account, &opts.new_account) {
            (Some(id), _) => Some((*id, self.kind_of(*id).await?)),
            (None, Some(n)) if !n.label.trim().is_empty() => None,
            (None, Some(_)) => return Err(Fail::bad("the new account needs a name")),
            (None, None) => return Err(Fail::bad("choose an account or name a new one")),
        };
        let p = parse_file(bytes, opts.parse.clone(), Depth::Full).await?;
        if p.mapping.is_empty() {
            return Err(Fail::bad(
                "the file's layout is not known: map its columns first",
            ));
        }
        if p.error_count > 0 && !opts.skip_errors {
            return Err(Fail(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "{} rows cannot be read; fix them or import without them",
                    p.error_count
                ),
                Some(json!({"errors": p.error_count, "error_rows": p.errors})),
            ));
        }
        if p.records.is_empty() {
            return Err(Fail::bad("the file has no rows to import"));
        }
        let (first_ms, last_ms) = span(&p);
        let w = self.ctx.trade_writer();
        let (existing_fills, existing_income) = match &target {
            Some((id, _)) => (w.fills(*id).await?, w.income(*id).await?),
            None => (Vec::new(), Vec::new()),
        };
        let records: Vec<parse::Record> = p.records.into_iter().map(|(_, r)| r).collect();
        let plan = dedupe::plan(records, &existing_fills, &existing_income);
        let mut res = ImportResult {
            rows: p.rows,
            duplicates: plan.duplicates,
            errors: p.error_count,
            skipped: p.skipped,
            ..Default::default()
        };
        if plan.fills.is_empty() && plan.income.is_empty() {
            // Nothing new: nothing is written and nothing recorded, so a second import changes nothing.
            res.account = target.map(|t| t.0).unwrap_or(0);
            return Ok(res);
        }
        let (account, kind, created) = match target {
            Some((id, kind)) => (id, kind, false),
            None => {
                let n = opts.new_account.as_ref().expect("checked above");
                let venue = n
                    .exchange
                    .clone()
                    .or_else(|| p.format.map(|f| f.venue.to_string()))
                    .unwrap_or_else(|| "other".into());
                let id = w.add_manual_account(&venue, &n.label).await?;
                (id, MANUAL_KIND.to_string(), true)
            }
        };
        let db = self.ctx.db();
        let t = db.prefix().to_string();
        db.execute(
            &format!(
                "INSERT INTO {t}imports (account_id, created_account, file_name, format, file_kind, rows, errors, skipped, \
                 first_ms, last_ms, status, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'running', ?)"
            ),
            &[
                json!(account),
                json!(created as i64),
                json!(name),
                json!(p.format.map(|f| f.id).unwrap_or("mapped")),
                json!(p.kind.trim_end_matches(';')),
                json!(p.rows),
                json!(p.error_count),
                json!(p.skipped),
                json!(first_ms),
                json!(last_ms),
                json!(self.ctx.now_ms()),
            ],
        )
        .await?;
        let import_id = db
            .fetch_optional(&format!("SELECT MAX(id) AS id FROM {t}imports"), &[])
            .await?
            .and_then(|r| r.get("id").and_then(Value::as_i64))
            .ok_or_else(|| anyhow::anyhow!("the import was not recorded"))?;
        let stored = w
            .insert_import(account, import_id, &plan.fills, &plan.income)
            .await;
        let (new_fills, new_income) = match stored {
            Ok((f, n)) => (f.len(), n),
            Err(e) => {
                let _ = db
                    .execute(
                        &format!("DELETE FROM {t}imports WHERE id = ?"),
                        &[json!(import_id)],
                    )
                    .await;
                return Err(e.into());
            }
        };
        // Rows the store already had (a race with a sync) count as duplicates.
        res.duplicates += plan.fills.len() - new_fills + plan.income.len() - new_income;
        db.execute(
            &format!(
                "UPDATE {t}imports SET new_fills = ?, new_income = ?, duplicates = ?, status = 'done' WHERE id = ?"
            ),
            &[json!(new_fills), json!(new_income), json!(res.duplicates), json!(import_id)],
        )
        .await?;
        res.trades = self.rebuild(account, &kind).await?;
        res.import_id = Some(import_id);
        res.account = account;
        res.created_account = created;
        res.new_fills = new_fills;
        res.new_income = new_income;
        Ok(res)
    }

    /// Does the account still hold rows of an import that was not undone?
    async fn has_imports(&self, account: i64) -> Result<bool> {
        let db = self.ctx.db();
        let t = db.prefix();
        Ok(db
            .fetch_optional(
                &format!(
                    "SELECT id FROM {t}imports WHERE account_id = ? AND status = 'done' LIMIT 1"
                ),
                &[json!(account)],
            )
            .await?
            .is_some())
    }

    /// Rebuilds the account's trades the way `sync.history` does. On an account whose exchange reports its own
    /// trades (OKX, Gate), trades built from fills are added only where no reported trade of the same coin and
    /// direction overlaps them (history the API no longer serves), under the source `import`. Returns how many
    /// trades the account has.
    pub async fn rebuild(&self, account: i64, kind: &str) -> Result<usize> {
        let source = sealpilot_plugin_sync_history::source_of(kind);
        sealpilot_plugin_sync_history::store_trips(
            &self.ctx,
            account,
            source,
            &HistoryBatch::default(),
        )
        .await?;
        let w = self.ctx.trade_writer();
        if source != "fills" {
            let mut extra: Vec<Value> = Vec::new();
            if self.has_imports(account).await? {
                let fills: Vec<sealpilot_core::Fill> = w
                    .fills(account)
                    .await?
                    .iter()
                    .map(|f| Ok(serde_json::from_value(serde_json::to_value(f)?)?))
                    .collect::<Result<_>>()?;
                let income: Vec<sealpilot_core::Income> = w
                    .income(account)
                    .await?
                    .iter()
                    .map(|i| {
                        Ok(sealpilot_core::Income {
                            ts: i.ts,
                            kind: serde_json::from_value(serde_json::to_value(i.kind)?)?,
                            inst: i.inst.clone(),
                            amount: i.amount,
                        })
                    })
                    .collect::<Result<_>>()?;
                let reported: Vec<sealpilot_core::Trip> = w
                    .trips(account, Some(source))
                    .await?
                    .into_iter()
                    .filter_map(|v| serde_json::from_value(v).ok())
                    .collect();
                for t in sealpilot_core::build_trips(&fills, &income) {
                    let overlaps = reported.iter().any(|r| {
                        r.base.eq_ignore_ascii_case(&t.base)
                            && r.dir == t.dir
                            && r.opened_ms <= t.closed_ms
                            && t.opened_ms <= r.closed_ms
                    });
                    if !overlaps {
                        extra.push(serde_json::to_value(&t)?);
                    }
                }
            }
            w.save_trips(account, IMPORT_SOURCE, &extra, true).await?;
        }
        Ok(w.trips(account, None).await?.len())
    }

    /// Undoes one import: deletes exactly its rows and rebuilds the account's trades.
    pub async fn undo(&self, id: i64) -> std::result::Result<Value, Fail> {
        let _g = self.lock.lock().await;
        let db = self.ctx.db();
        let t = db.prefix().to_string();
        let row = db
            .fetch_optional(
                &format!("SELECT account_id, status FROM {t}imports WHERE id = ?"),
                &[json!(id)],
            )
            .await?
            .ok_or_else(|| Fail(StatusCode::NOT_FOUND, "no such import".into(), None))?;
        if row.get("status").and_then(Value::as_str) != Some("done") {
            return Err(Fail(
                StatusCode::CONFLICT,
                "this import was undone already".into(),
                None,
            ));
        }
        let account = row.get("account_id").and_then(Value::as_i64).unwrap_or(0);
        let (fills, income) = self.ctx.trade_writer().delete_import(account, id).await?;
        db.execute(
            &format!("UPDATE {t}imports SET status = 'undone', undone_at = ? WHERE id = ?"),
            &[json!(self.ctx.now_ms()), json!(id)],
        )
        .await?;
        // The account may be gone (deleted with its rows); then there is nothing to rebuild.
        let trades = match self.kind_of(account).await {
            Ok(kind) => self.rebuild(account, &kind).await?,
            Err(_) => 0,
        };
        Ok(json!({"ok": true, "deleted_fills": fills, "deleted_income": income, "trades": trades}))
    }
}

async fn list_imports(State(st): State<Arc<Importer>>) -> Res<Value> {
    let db = st.ctx.db();
    let t = db.prefix();
    let rows = db
        .fetch_all(
            &format!(
                "SELECT id, account_id, created_account, file_name, format, file_kind, rows, new_fills, new_income, \
                 duplicates, errors, skipped, first_ms, last_ms, status, created_at, undone_at \
                 FROM {t}imports WHERE status != 'running' ORDER BY id DESC LIMIT 200"
            ),
            &[],
        )
        .await?;
    Ok(Json(json!({"imports": rows})))
}

async fn undo(State(st): State<Arc<Importer>>, Path(id): Path<i64>) -> Res<Value> {
    Ok(Json(st.undo(id).await?))
}

#[cfg(test)]
mod tests;
