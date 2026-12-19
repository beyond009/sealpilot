//! `journal.notes`: what the owner wrote about each closed trade (a note, tags, followed the plan or not, the
//! planned stop), and the owner's own tag list.
//!
//! - Storage: the app's `trip_notes` table, adopted in place (`[storage] adopt`), one row per trade that has
//!   something written. The tag list stays in its `settings` row (`journal_tags`), which the kernel gives this
//!   plugin ([`Ctx::legacy_setting`]). Preset tags are named in the browser; only the owner's own tags and the
//!   presets they hid are stored.
//! - Routes (`/api/p/journal.notes/`, the owner's session): `GET|PUT /notes`, `GET|PUT /tags`,
//!   `POST /tags/rename`. The app keeps the old addresses (`/api/trade/notes`, `/api/journal/tags`,
//!   `/api/journal/tags/rename`) as aliases of these.
//! - Service: `notes:journal` ([`NoteStore`]), which the kernel's journal facade (`ctx.journal().notes()`) and the
//!   app's daily report read. Plugins never get it directly.
//! - Events: `note.saved@1` after every save; answers `trade.stop_price@1` at prio 10 with the note's stop.
//! - Browser part: the notes in a trade's detail (`trade.panel`, key `notes`) and the trades closed in the last
//!   day on the live page (`live.section`, key `recent-closes`).
//!
//! The prompt texts the monitor sends when a position opens or closes are in [`prompts`].

pub mod prompts;

use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use sealpilot_kernel::events::{stop_price_prio, NoteSaved, TradeStopPrice};
use sealpilot_kernel::{BoxFuture, Ctx, Manifest, NoteRecord, NoteStore, Plugin, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub const ID: &str = "journal.notes";
pub const MAX_NOTE_CHARS: usize = 4000;
pub const MAX_TAG_CHARS: usize = 24;
pub const MAX_TAGS_PER_TRADE: usize = 12;
pub const MAX_CUSTOM_TAGS: usize = 40;
/// Longest note text a plugin reads through the journal facade.
const FACADE_NOTE_CHARS: usize = 2000;
const TAGS_ROW: &str = "journal_tags";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TripNote {
    pub account_id: i64,
    pub key: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub plan: Option<bool>,
    /// The planned stop price; with it the trade's result reads in R.
    #[serde(default)]
    pub stop: Option<f64>,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TagSettings {
    /// The owner's own tags, in the order they were added.
    pub tags: Vec<String>,
    /// Preset tags the owner took out of the picker.
    pub hidden_presets: Vec<String>,
}

/// A tag as typed: trimmed, inner spaces collapsed, no leading '#', at most 24 characters.
pub fn clean_tag(tag: &str) -> String {
    let t = tag.trim().trim_start_matches('#');
    let joined = t.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.chars().take(MAX_TAG_CHARS).collect()
}

fn clean_tags(tags: &[String], max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tags.iter().map(|t| clean_tag(t)) {
        if !t.is_empty() && !out.contains(&t) && out.len() < max {
            out.push(t);
        }
    }
    out
}

/// Whether anything is written: text, a tag, or the plan mark (a stop alone does not count).
pub fn is_written(n: &NoteRecord) -> bool {
    !n.text.trim().is_empty() || !n.tags.is_empty() || n.plan.is_some()
}

pub struct NotesPlugin;

sealpilot_kernel::builtin!(|| Box::new(NotesPlugin));

/// The constructor, for test kernels that list their plugins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(NotesPlugin)
}

impl Plugin for NotesPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let store = Arc::new(Store { ctx: ctx.clone() });
            ctx.provide::<dyn NoteStore>("journal", store.clone())?;
            ctx.answer::<TradeStopPrice>(stop_price_prio::JOURNAL, |ctx, q| {
                Box::pin(async move { Store { ctx }.stop_of(q.account, &q.key).await })
            })?;
            ctx.route(
                Router::new()
                    .route("/notes", get(list).put(put))
                    .route("/tags", get(get_tags).put(put_tags))
                    .route("/tags/rename", post(rename_tag))
                    .with_state(store),
            )?;
            Ok(())
        })
    }
}

/// A refusal or failure as the app's API answers it: `{"error": …}`.
pub struct Fail(StatusCode, String);

impl Fail {
    fn bad(msg: impl Into<String>) -> Fail {
        Fail(StatusCode::BAD_REQUEST, msg.into())
    }
}

impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Fail {
        tracing::error!(plugin = ID, error = %e, "journal notes");
        Fail(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into())
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

type Res<T> = std::result::Result<Json<T>, Fail>;

/// The `notes:journal` service and the routes, over the adopted table and the tag row.
pub struct Store {
    ctx: Ctx,
}

fn note_of(r: &Map<String, Value>) -> TripNote {
    TripNote {
        account_id: r.get("account_id").and_then(Value::as_i64).unwrap_or(0),
        key: r
            .get("trip_key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        note: r
            .get("note")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        tags: r
            .get("tags")
            .and_then(Value::as_str)
            .and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or_default(),
        plan: r.get("plan").and_then(Value::as_i64).map(|p| p != 0),
        stop: r.get("stop").and_then(Value::as_f64),
        updated_at: r.get("updated_at").and_then(Value::as_i64).unwrap_or(0),
    }
}

const COLUMNS: &str = "account_id, trip_key, note, tags, plan, stop, updated_at";

impl Store {
    /// Every note, newest first.
    pub async fn all(&self) -> Result<Vec<TripNote>> {
        let rows = self
            .ctx
            .db()
            .fetch_all(
                &format!("SELECT {COLUMNS} FROM trip_notes ORDER BY updated_at DESC"),
                &[],
            )
            .await?;
        Ok(rows.iter().map(note_of).collect())
    }

    async fn stop_of(&self, account: i64, key: &str) -> Option<f64> {
        let r = self
            .ctx
            .db()
            .fetch_optional(
                "SELECT stop FROM trip_notes WHERE account_id = ? AND trip_key = ? AND stop > 0",
                &[json!(account), json!(key)],
            )
            .await
            .ok()??;
        r.get("stop").and_then(Value::as_f64)
    }

    async fn account_exists(&self, id: i64) -> Result<bool> {
        Ok(self.ctx.accounts().list().await?.iter().any(|a| a.id == id))
    }

    async fn tags(&self) -> Result<TagSettings> {
        let v = self.ctx.legacy_setting(TAGS_ROW)?.get().await?;
        Ok(v.and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default())
    }

    async fn store_tags(&self, t: &TagSettings) -> Result<()> {
        self.ctx
            .legacy_setting(TAGS_ROW)?
            .set(&serde_json::to_string(t)?)
            .await
    }

    async fn saved(&self, account: i64, key: &str, removed: bool) {
        let ev = NoteSaved {
            account,
            key: key.to_string(),
            removed,
        };
        if let Err(e) = self.ctx.emit(ev).await {
            tracing::warn!(plugin = ID, error = %e, "note.saved not emitted");
        }
    }

    /// Saves one trade's note. Nothing written (no text, no tags, plan not said, no stop) removes it.
    pub async fn put(&self, n: TripNote) -> std::result::Result<Option<TripNote>, Fail> {
        if n.key.is_empty() || n.key.len() > 200 {
            return Err(Fail::bad("bad trade key"));
        }
        if n.note.chars().count() > MAX_NOTE_CHARS {
            return Err(Fail::bad(format!(
                "a note holds at most {MAX_NOTE_CHARS} characters"
            )));
        }
        if !self.account_exists(n.account_id).await? {
            return Err(Fail(StatusCode::NOT_FOUND, "no such account".into()));
        }
        if n.stop.is_some_and(|x| !x.is_finite() || x <= 0.0) {
            return Err(Fail::bad("the stop is a price above zero"));
        }
        let tags = clean_tags(&n.tags, MAX_TAGS_PER_TRADE);
        let note = n.note.trim_end().to_string();
        if note.trim().is_empty() && tags.is_empty() && n.plan.is_none() && n.stop.is_none() {
            self.ctx
                .db()
                .execute(
                    "DELETE FROM trip_notes WHERE account_id = ? AND trip_key = ?",
                    &[json!(n.account_id), json!(n.key)],
                )
                .await?;
            self.saved(n.account_id, &n.key, true).await;
            return Ok(None);
        }
        let saved = TripNote {
            account_id: n.account_id,
            key: n.key,
            note,
            tags,
            plan: n.plan,
            stop: n.stop,
            updated_at: chrono::Utc::now().timestamp_millis(),
        };
        self.ctx
            .db()
            .execute(
                "INSERT INTO trip_notes (account_id, trip_key, note, tags, plan, stop, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (account_id, trip_key) DO UPDATE SET note = excluded.note, tags = excluded.tags, \
                 plan = excluded.plan, stop = excluded.stop, updated_at = excluded.updated_at",
                &[
                    json!(saved.account_id),
                    json!(saved.key),
                    json!(saved.note),
                    json!(serde_json::to_string(&saved.tags).map_err(anyhow::Error::from)?),
                    json!(saved.plan),
                    json!(saved.stop),
                    json!(saved.updated_at),
                ],
            )
            .await?;
        self.saved(saved.account_id, &saved.key, false).await;
        Ok(Some(saved))
    }

    /// Renames one of the owner's tags on the tag list and on every trade that carries it. Each trade is updated
    /// only if its tags did not change meanwhile; the list is written last, so an interrupted rename can simply be
    /// repeated.
    pub async fn rename(&self, from: &str, to: &str) -> std::result::Result<TagSettings, Fail> {
        let to = clean_tag(to);
        let mut t = self.tags().await?;
        if to.is_empty() || !t.tags.iter().any(|x| x == from) {
            return Err(Fail::bad("no such tag"));
        }
        if to != from && t.tags.contains(&to) {
            return Err(Fail(StatusCode::CONFLICT, "that tag already exists".into()));
        }
        let db = self.ctx.db();
        let rows = db
            .fetch_all(
                "SELECT account_id, trip_key, tags FROM trip_notes WHERE tags LIKE ?",
                &[json!(format!("%{}%", from.replace('%', "")))],
            )
            .await?;
        for r in rows {
            let n = note_of(&r);
            let raw = r.get("tags").and_then(Value::as_str).unwrap_or("[]");
            if !n.tags.iter().any(|x| x == from) {
                continue;
            }
            let mut new: Vec<String> = Vec::new();
            for x in n.tags {
                let x = if x == from { to.clone() } else { x };
                if !new.contains(&x) {
                    new.push(x);
                }
            }
            let changed = db
                .execute(
                    "UPDATE trip_notes SET tags = ? WHERE account_id = ? AND trip_key = ? AND tags = ?",
                    &[
                        json!(serde_json::to_string(&new).map_err(anyhow::Error::from)?),
                        json!(n.account_id),
                        json!(n.key),
                        json!(raw),
                    ],
                )
                .await?;
            if changed > 0 {
                self.saved(n.account_id, &n.key, false).await;
            }
        }
        for x in t.tags.iter_mut() {
            if x == from {
                *x = to.clone();
            }
        }
        self.store_tags(&t).await?;
        Ok(t)
    }
}

#[async_trait]
impl NoteStore for Store {
    async fn notes(&self) -> Result<Vec<NoteRecord>> {
        Ok(self
            .all()
            .await?
            .into_iter()
            .map(|n| NoteRecord {
                account: n.account_id,
                key: n.key,
                text: n.note.trim().chars().take(FACADE_NOTE_CHARS).collect(),
                tags: n.tags,
                plan: n.plan,
                stop: n.stop,
            })
            .collect())
    }
}

type St = State<Arc<Store>>;

/// Every note written (one row per trade that has one), newest first.
async fn list(State(s): St) -> Res<Vec<TripNote>> {
    Ok(Json(s.all().await?))
}

async fn put(State(s): St, Json(n): Json<TripNote>) -> Res<Option<TripNote>> {
    Ok(Json(s.put(n).await?))
}

async fn get_tags(State(s): St) -> Res<TagSettings> {
    Ok(Json(s.tags().await?))
}

async fn put_tags(State(s): St, Json(t): Json<TagSettings>) -> Res<TagSettings> {
    let t = TagSettings {
        tags: clean_tags(&t.tags, MAX_CUSTOM_TAGS),
        hidden_presets: clean_tags(&t.hidden_presets, 64),
    };
    s.store_tags(&t).await?;
    Ok(Json(t))
}

#[derive(Deserialize)]
struct Rename {
    from: String,
    to: String,
}

async fn rename_tag(State(s): St, Json(r): Json<Rename>) -> Res<TagSettings> {
    Ok(Json(s.rename(&r.from, &r.to).await?))
}

sealpilot_kernel::assert_manifest!("plugin.toml");

#[cfg(test)]
mod tests;
