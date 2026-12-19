//! Trade notes: what the user wrote about each closed trade (a note, tags, followed the plan or
//! not), and the user's own tag list. Preset tags are named in the web app; only the user's own
//! tags and the presets they hid are stored, in `settings` under 'journal_tags'.

use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const MAX_NOTE_CHARS: usize = 4000;
pub const MAX_TAG_CHARS: usize = 24;
pub const MAX_TAGS_PER_TRADE: usize = 12;
pub const MAX_CUSTOM_TAGS: usize = 40;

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
    /// The user's own tags, in the order they were added.
    pub tags: Vec<String>,
    /// Preset tags the user took out of the picker.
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

type NoteRow = (i64, String, String, String, Option<bool>, Option<f64>, i64);

fn view((account_id, key, note, tags, plan, stop, updated_at): NoteRow) -> TripNote {
    TripNote {
        account_id,
        key,
        note,
        tags: serde_json::from_str(&tags).unwrap_or_default(),
        plan,
        stop,
        updated_at,
    }
}

/// Every note written (one row per trade that has one).
pub async fn list(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Result<Json<Vec<TripNote>>, ApiError> {
    let rows: Vec<NoteRow> = sqlx::query_as(
        "SELECT account_id, trip_key, note, tags, plan, stop, updated_at FROM trip_notes ORDER BY updated_at DESC",
    )
    .fetch_all(&s.db)
    .await?;
    Ok(Json(rows.into_iter().map(view).collect()))
}

/// Save one trade's note. Nothing written (no text, no tags, plan not said) removes it.
pub async fn put(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(n): Json<TripNote>,
) -> Result<Json<Option<TripNote>>, ApiError> {
    if n.key.is_empty() || n.key.len() > 200 {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "bad trade key"));
    }
    if n.note.chars().count() > MAX_NOTE_CHARS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("a note holds at most {MAX_NOTE_CHARS} characters"),
        ));
    }
    let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM accounts WHERE id = ?")
        .bind(n.account_id)
        .fetch_optional(&s.db)
        .await?;
    if exists.is_none() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "no such account"));
    }
    if n.stop.is_some_and(|x| !x.is_finite() || x <= 0.0) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "the stop is a price above zero",
        ));
    }
    let tags = clean_tags(&n.tags, MAX_TAGS_PER_TRADE);
    let note = n.note.trim_end().to_string();
    if note.trim().is_empty() && tags.is_empty() && n.plan.is_none() && n.stop.is_none() {
        sqlx::query("DELETE FROM trip_notes WHERE account_id = ? AND trip_key = ?")
            .bind(n.account_id)
            .bind(&n.key)
            .execute(&s.db)
            .await?;
        return Ok(Json(None));
    }
    let saved = TripNote {
        account_id: n.account_id,
        key: n.key,
        note,
        tags,
        plan: n.plan,
        stop: n.stop,
        updated_at: now_ms(),
    };
    sqlx::query(
        "INSERT INTO trip_notes (account_id, trip_key, note, tags, plan, stop, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (account_id, trip_key) DO UPDATE SET note = excluded.note, tags = excluded.tags,
         plan = excluded.plan, stop = excluded.stop, updated_at = excluded.updated_at",
    )
    .bind(saved.account_id)
    .bind(&saved.key)
    .bind(&saved.note)
    .bind(serde_json::to_string(&saved.tags).expect("tags json"))
    .bind(saved.plan)
    .bind(saved.stop)
    .bind(saved.updated_at)
    .execute(&s.db)
    .await?;
    Ok(Json(Some(saved)))
}

/// For the daily report: how many of today's closed trades have nothing written yet (a stop alone
/// does not count). None when all have notes or none closed. Today only; older trades are never chased.
pub async fn report_line(s: &AppState, today: &[(i64, String)], lang: &str) -> Option<String> {
    if today.is_empty() {
        return None;
    }
    let written: Vec<(i64, String)> = sqlx::query_as(
        "SELECT account_id, trip_key FROM trip_notes WHERE trim(note) <> '' OR tags <> '[]' OR plan IS NOT NULL",
    )
    .fetch_all(&s.db)
    .await
    .ok()?;
    let missing = today.iter().filter(|k| !written.contains(k)).count();
    if missing == 0 {
        return None;
    }
    let n = today.len();
    Some(if lang == "zh" {
        format!("今天平仓的 {n} 笔里，还有 {missing} 笔没写笔记。趁还记得，在交易页写两句。")
    } else {
        format!("{missing} of today's {n} closed trades have no notes yet. A line or two on the trades page, while you still remember.")
    })
}

#[derive(Debug, Serialize)]
pub struct ObservedStop {
    pub account_id: i64,
    pub base: String,
    pub dir: String,
    /// Open time as the exchange reported it on the live position (the trade's may differ a little).
    pub opened_ms: i64,
    pub stop_px: f64,
}

/// The first loss-side stop the monitor saw on each position it watched.
pub async fn observed_stops(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Result<Json<Vec<ObservedStop>>, ApiError> {
    let rows: Vec<(i64, String, String, i64, f64)> = sqlx::query_as(
        "SELECT account_id, base, dir, opened_ms, first_stop_px FROM trip_stop_cover WHERE first_stop_px IS NOT NULL",
    )
    .fetch_all(&s.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|(account_id, base, dir, opened_ms, stop_px)| ObservedStop {
                account_id,
                base,
                dir,
                opened_ms,
                stop_px,
            })
            .collect(),
    ))
}

async fn load_tags(s: &AppState) -> Result<TagSettings, ApiError> {
    let v: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'journal_tags'")
            .fetch_optional(&s.db)
            .await?;
    Ok(v.and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default())
}

async fn store_tags(s: &AppState, t: &TagSettings) -> Result<(), ApiError> {
    sqlx::query("INSERT INTO settings (key, value) VALUES ('journal_tags', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(serde_json::to_string(t).expect("tags json"))
        .execute(&s.db)
        .await?;
    Ok(())
}

pub async fn get_tags(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Result<Json<TagSettings>, ApiError> {
    Ok(Json(load_tags(&s).await?))
}

pub async fn put_tags(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(t): Json<TagSettings>,
) -> Result<Json<TagSettings>, ApiError> {
    let t = TagSettings {
        tags: clean_tags(&t.tags, MAX_CUSTOM_TAGS),
        hidden_presets: clean_tags(&t.hidden_presets, 64),
    };
    store_tags(&s, &t).await?;
    Ok(Json(t))
}

#[derive(Deserialize)]
pub struct Rename {
    from: String,
    to: String,
}

/// Rename one of the user's tags, on the tag list and on every trade that carries it, together.
pub async fn rename_tag(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(r): Json<Rename>,
) -> Result<Json<TagSettings>, ApiError> {
    let to = clean_tag(&r.to);
    let mut t = load_tags(&s).await?;
    if to.is_empty() || !t.tags.contains(&r.from) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "no such tag"));
    }
    if to != r.from && t.tags.contains(&to) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "that tag already exists",
        ));
    }
    let mut tx = s.db.begin().await?;
    let rows: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT account_id, trip_key, tags FROM trip_notes WHERE tags LIKE ?")
            .bind(format!("%{}%", r.from.replace('%', "")))
            .fetch_all(&mut *tx)
            .await?;
    for (a, k, tags) in rows {
        let old: Vec<String> = serde_json::from_str(&tags).unwrap_or_default();
        if !old.contains(&r.from) {
            continue;
        }
        let mut new: Vec<String> = Vec::new();
        for x in old {
            let x = if x == r.from { to.clone() } else { x };
            if !new.contains(&x) {
                new.push(x);
            }
        }
        sqlx::query("UPDATE trip_notes SET tags = ? WHERE account_id = ? AND trip_key = ?")
            .bind(serde_json::to_string(&new).expect("tags json"))
            .bind(a)
            .bind(k)
            .execute(&mut *tx)
            .await?;
    }
    for x in t.tags.iter_mut() {
        if *x == r.from {
            *x = to.clone();
        }
    }
    sqlx::query("INSERT INTO settings (key, value) VALUES ('journal_tags', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(serde_json::to_string(&t).expect("tags json"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_cleaned() {
        assert_eq!(clean_tag("  ##too   early  "), "too early");
        assert_eq!(clean_tag(&"x".repeat(40)).len(), MAX_TAG_CHARS);
        let v = vec!["a".into(), " a ".into(), "".into(), "b".into()];
        assert_eq!(clean_tags(&v, 10), vec!["a", "b"]);
    }
}
