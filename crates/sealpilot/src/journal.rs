//! The journal's place in the app. The journal itself is two built-in plugins: `journal.notes` (notes, tags, the
//! plan mark and the planned stop on closed trades) and `journal.plans` (the plan written while a position is
//! open). What stays here:
//!
//! - the old addresses `/api/trade/notes`, `/api/journal/tags`, `/api/journal/tags/rename` and `/api/plans`, as
//!   aliases of the plugins' routes (404 while the plugin is off);
//! - the prompts the monitor sends when a position opens or closes (their text is `journal.notes`'s
//!   [`prompts`](sealpilot_plugin_journal_notes::prompts)) and the daily report's line about unwritten notes,
//!   read through the `notes` service (no line while `journal.notes` is off);
//! - the app's address for links in messages, and the stops the monitor saw (the monitor's records).

use crate::auth::Authed;
use crate::{ApiError, AppState};
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use sealpilot_kernel::NoteStore;
use sealpilot_plugin_journal_notes::prompts::{self, PromptPosition};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tower::ServiceExt;

pub use sealpilot_plugin_journal_notes::ID as NOTES_PLUGIN;
pub use sealpilot_plugin_journal_plans::ID as PLANS_PLUGIN;

/// Hands a request on an old address to the plugin's route `/api/p/<plugin><path>`, with the owner's session
/// (the kernel checks it again and strips it before the plugin sees the request).
pub(crate) async fn forward(s: &AppState, plugin: &str, path: &str, req: Request) -> Response {
    let (mut parts, body) = req.into_parts();
    let pq = match parts.uri.query() {
        Some(q) => format!("/api/p/{plugin}{path}?{q}"),
        None => format!("/api/p/{plugin}{path}"),
    };
    let Ok(uri) = pq.parse::<axum::http::Uri>() else {
        return (StatusCode::NOT_FOUND, "no such address").into_response();
    };
    parts.uri = uri;
    // A fresh request: the app router's extensions (its matched path) must not reach the kernel's router.
    let mut fresh = Request::new(body);
    *fresh.method_mut() = parts.method;
    *fresh.uri_mut() = parts.uri;
    *fresh.headers_mut() = parts.headers;
    match s.kernel.router().oneshot(fresh).await {
        Ok(r) => r,
        Err(e) => match e {},
    }
}

/// `/api/trade/notes` → `journal.notes` `/notes`.
pub async fn notes_alias(_: Authed, State(s): State<Arc<AppState>>, req: Request) -> Response {
    forward(&s, NOTES_PLUGIN, "/notes", req).await
}

/// `/api/journal/tags` → `journal.notes` `/tags`.
pub async fn tags_alias(_: Authed, State(s): State<Arc<AppState>>, req: Request) -> Response {
    forward(&s, NOTES_PLUGIN, "/tags", req).await
}

/// `/api/journal/tags/rename` → `journal.notes` `/tags/rename`.
pub async fn rename_alias(_: Authed, State(s): State<Arc<AppState>>, req: Request) -> Response {
    forward(&s, NOTES_PLUGIN, "/tags/rename", req).await
}

/// `/api/plans` → `journal.plans` `/plans`.
pub async fn plans_alias(_: Authed, State(s): State<Arc<AppState>>, req: Request) -> Response {
    forward(&s, PLANS_PLUGIN, "/plans", req).await
}

/// For the daily report: how many of today's closed trades have nothing written yet (a stop alone does not
/// count). None when all have notes, none closed, or `journal.notes` is off. Today only; older trades are never
/// chased.
pub async fn report_line(s: &AppState, today: &[(i64, String)], lang: &str) -> Option<String> {
    if today.is_empty() {
        return None;
    }
    let notes = s.kernel.service::<dyn NoteStore>()?.notes().await.ok()?;
    let written: Vec<(i64, &str)> = notes
        .iter()
        .filter(|n| sealpilot_plugin_journal_notes::is_written(n))
        .map(|n| (n.account, n.key.as_str()))
        .collect();
    let missing = today
        .iter()
        .filter(|(a, k)| !written.contains(&(*a, k.as_str())))
        .count();
    prompts::report_line(today.len(), missing, lang)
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

fn position(t: &sealpilot_core::live::LiveTrip) -> PromptPosition<'_> {
    PromptPosition {
        account: t.account,
        base: &t.base,
        dir: match t.dir {
            sealpilot_core::Dir::Long => "long",
            sealpilot_core::Dir::Short => "short",
        },
        opened_ms: t.opened_ms,
    }
}

/// The message when a position opens: write the plan now.
pub fn open_prompt(
    t: &sealpilot_core::live::LiveTrip,
    account: &str,
    lang: &str,
    url: Option<&str>,
) -> String {
    prompts::open_prompt(&position(t), account, lang, url)
}

/// The message when a position closes: a line or two while it is fresh.
pub fn close_prompt(
    t: &sealpilot_core::live::LiveTrip,
    account: &str,
    pnl: Option<f64>,
    lang: &str,
    url: Option<&str>,
) -> String {
    prompts::close_prompt(&position(t), account, pnl, lang, url)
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
}
