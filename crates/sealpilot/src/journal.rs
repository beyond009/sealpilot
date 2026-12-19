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

// ---------- plans written while a position is open ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PositionPlan {
    pub account_id: i64,
    #[serde(default)]
    pub inst: String,
    pub base: String,
    pub dir: String,
    pub opened_ms: i64,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub stop: Option<f64>,
    #[serde(default)]
    pub target: Option<f64>,
    #[serde(default)]
    pub updated_at: i64,
}

type PlanRow = (
    i64,
    String,
    String,
    String,
    i64,
    String,
    Option<f64>,
    Option<f64>,
    i64,
);

pub async fn plans(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Result<Json<Vec<PositionPlan>>, ApiError> {
    let rows: Vec<PlanRow> = sqlx::query_as(
        "SELECT account_id, inst, base, dir, opened_ms, reason, stop, target, updated_at FROM position_plans ORDER BY opened_ms DESC",
    )
    .fetch_all(&s.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(
                |(account_id, inst, base, dir, opened_ms, reason, stop, target, updated_at)| {
                    PositionPlan {
                        account_id,
                        inst,
                        base,
                        dir,
                        opened_ms,
                        reason,
                        stop,
                        target,
                        updated_at,
                    }
                },
            )
            .collect(),
    ))
}

/// Save a position's plan; an empty one (no reason, stop or target) is removed.
pub async fn put_plan(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(p): Json<PositionPlan>,
) -> Result<Json<Option<PositionPlan>>, ApiError> {
    if p.base.is_empty() || p.base.len() > 40 || !matches!(p.dir.as_str(), "long" | "short") {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "bad position"));
    }
    if p.reason.chars().count() > MAX_NOTE_CHARS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("a plan holds at most {MAX_NOTE_CHARS} characters"),
        ));
    }
    let bad = |x: Option<f64>| x.is_some_and(|v| !v.is_finite() || v <= 0.0);
    if bad(p.stop) || bad(p.target) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "stop and target are prices above zero",
        ));
    }
    let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM accounts WHERE id = ?")
        .bind(p.account_id)
        .fetch_optional(&s.db)
        .await?;
    if exists.is_none() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "no such account"));
    }
    let reason = p.reason.trim_end().to_string();
    if reason.trim().is_empty() && p.stop.is_none() && p.target.is_none() {
        sqlx::query("DELETE FROM position_plans WHERE account_id = ? AND base = ? AND dir = ? AND opened_ms = ?")
            .bind(p.account_id)
            .bind(&p.base)
            .bind(&p.dir)
            .bind(p.opened_ms)
            .execute(&s.db)
            .await?;
        return Ok(Json(None));
    }
    let saved = PositionPlan {
        reason,
        updated_at: now_ms(),
        ..p
    };
    sqlx::query(
        "INSERT INTO position_plans (account_id, inst, base, dir, opened_ms, reason, stop, target, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (account_id, base, dir, opened_ms) DO UPDATE SET inst = excluded.inst, reason = excluded.reason,
         stop = excluded.stop, target = excluded.target, updated_at = excluded.updated_at",
    )
    .bind(saved.account_id)
    .bind(&saved.inst)
    .bind(&saved.base)
    .bind(&saved.dir)
    .bind(saved.opened_ms)
    .bind(&saved.reason)
    .bind(saved.stop)
    .bind(saved.target)
    .bind(saved.updated_at)
    .execute(&s.db)
    .await?;
    Ok(Json(Some(saved)))
}

// ---------- links in messages ----------

#[derive(Deserialize)]
pub struct AppUrl {
    url: String,
}

/// The address the app is opened at, sent by the browser, so messages can link back to a trade.
/// Only an https origin is kept (or localhost, for trying it out).
pub fn clean_origin(url: &str) -> Option<String> {
    let u = url.trim().trim_end_matches('/');
    let rest = u.strip_prefix("https://").or_else(|| {
        u.strip_prefix("http://")
            .filter(|r| r.starts_with("localhost") || r.starts_with("127.0.0.1"))
    })?;
    let host_ok = !rest.is_empty()
        && rest.len() <= 200
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'));
    host_ok.then(|| u.to_string())
}

pub async fn put_app_url(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(a): Json<AppUrl>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let Some(url) = clean_origin(&a.url) else {
        return Ok(Json(serde_json::json!({"kept": false})));
    };
    sqlx::query("INSERT INTO settings (key, value) VALUES ('app_url', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(&url)
        .execute(&s.db)
        .await?;
    Ok(Json(serde_json::json!({"kept": true})))
}

pub async fn app_url(s: &AppState) -> Option<String> {
    sqlx::query_scalar("SELECT value FROM settings WHERE key = 'app_url'")
        .fetch_optional(&s.db)
        .await
        .ok()?
}

fn dir_word(dir: sealpilot_core::Dir, zh: bool) -> &'static str {
    match (dir, zh) {
        (sealpilot_core::Dir::Long, true) => "多单",
        (sealpilot_core::Dir::Short, true) => "空单",
        (sealpilot_core::Dir::Long, false) => "long",
        (sealpilot_core::Dir::Short, false) => "short",
    }
}

fn dir_slug(dir: sealpilot_core::Dir) -> &'static str {
    match dir {
        sealpilot_core::Dir::Long => "long",
        sealpilot_core::Dir::Short => "short",
    }
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The message when a position opens: write the plan now.
pub fn open_prompt(
    t: &sealpilot_core::live::LiveTrip,
    account: &str,
    lang: &str,
    url: Option<&str>,
) -> String {
    let zh = lang == "zh";
    let link = url.map(|u| {
        format!(
            "{u}/#live/plan/{}/{}/{}/{}",
            t.account,
            enc(&t.base),
            dir_slug(t.dir),
            t.opened_ms
        )
    });
    let head = if zh {
        format!(
            "{} {}开仓了（{account}）。趁现在写下计划：为什么进、止损在哪、目标在哪。",
            t.base,
            dir_word(t.dir, true)
        )
    } else {
        format!("{} {} opened ({account}). Write the plan while it is fresh: why in, where the stop is, where the target is.", t.base, dir_word(t.dir, false))
    };
    match link {
        Some(l) => format!("{head}\n{l}"),
        None => head,
    }
}

/// The message when a position closes: a line or two while it is fresh.
pub fn close_prompt(
    t: &sealpilot_core::live::LiveTrip,
    account: &str,
    pnl: Option<f64>,
    lang: &str,
    url: Option<&str>,
) -> String {
    let zh = lang == "zh";
    let link = url.map(|u| {
        format!(
            "{u}/#trades/t/{}/{}/{}/{}",
            t.account,
            enc(&t.base),
            dir_slug(t.dir),
            t.opened_ms
        )
    });
    let result = pnl.map(|p| format!("{}{:.2}", if p > 0.0 { "+" } else { "" }, p));
    let head = match (zh, result) {
        (true, Some(r)) => format!(
            "{} {}已平仓（{account}），{r}。趁还记得，写两句笔记。",
            t.base,
            dir_word(t.dir, true)
        ),
        (true, None) => format!(
            "{} {}已平仓（{account}）。趁还记得，写两句笔记。",
            t.base,
            dir_word(t.dir, true)
        ),
        (false, Some(r)) => format!(
            "{} {} closed ({account}), {r}. A line or two of notes while you still remember.",
            t.base,
            dir_word(t.dir, false)
        ),
        (false, None) => format!(
            "{} {} closed ({account}). A line or two of notes while you still remember.",
            t.base,
            dir_word(t.dir, false)
        ),
    };
    match link {
        Some(l) => format!("{head}\n{l}"),
        None => head,
    }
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
    fn prompts_link_to_the_position() {
        let t: sealpilot_core::live::LiveTrip = serde_json::from_value(serde_json::json!({
            "key": "k", "account": 3, "inst": "BTC-USDT-SWAP", "base": "BTC", "dir": "short", "first_seen": 1,
            "opened_ms": 1700000000000i64, "entry": 100.0, "mark": 100.0, "qty": 1.0, "upl": 0.0, "notional": 100.0,
            "last_qty": 1.0, "last_upl": 0.0, "max_qty": 1.0, "max_notional": 100.0, "stop_frac": 0.0, "stop_loss": 0.0,
            "closed_ms": null
        }))
        .unwrap();
        let o = open_prompt(&t, "main", "zh", Some("https://x.org"));
        assert!(o.starts_with("BTC 空单开仓了（main）"), "{o}");
        assert!(
            o.ends_with("\nhttps://x.org/#live/plan/3/BTC/short/1700000000000"),
            "{o}"
        );
        let c = close_prompt(&t, "main", Some(-12.345), "en", None);
        assert_eq!(
            c,
            "BTC short closed (main), -12.35. A line or two of notes while you still remember."
        );
        assert_eq!(enc("1000 PEPE"), "1000%20PEPE");
    }

    #[test]
    fn only_an_https_origin_is_kept() {
        assert_eq!(
            clean_origin("https://my.example.org/").as_deref(),
            Some("https://my.example.org")
        );
        assert_eq!(
            clean_origin("http://localhost:5173").as_deref(),
            Some("http://localhost:5173")
        );
        assert!(clean_origin("http://my.example.org").is_none());
        assert!(clean_origin("https://x.org/a?b").is_none());
        assert!(clean_origin("javascript:alert(1)").is_none());
    }

    #[test]
    fn tags_are_cleaned() {
        assert_eq!(clean_tag("  ##too   early  "), "too early");
        assert_eq!(clean_tag(&"x".repeat(40)).len(), MAX_TAG_CHARS);
        let v = vec!["a".into(), " a ".into(), "".into(), "b".into()];
        assert_eq!(clean_tags(&v, 10), vec!["a", "b"]);
    }
}
