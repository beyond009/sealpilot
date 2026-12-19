//! `ai.mind`: state of mind. A daily check-in (mood, sleep, stress, the owner's own emotion tags, a note),
//! how trading went on days in each state, and the calm-down chat.
//!
//! - `GET /api/p/ai.mind/mind`: today's check-in, the recent ones, iPhone Health (when a `health` provider
//!   runs), how the days went in each state, and today so far.
//! - `PUT /api/p/ai.mind/checkin`: today's check-in (replaces an earlier one from today); emits
//!   `checkin.saved@1`.
//! - `POST /api/p/ai.mind/ask/stream` (and `/ask`): the calm-down chat, with the history tools.
//! - Service `checkins:mind` for `ai.chat` and `mcp.server` (`read:checkins`).
//! - Storage: the app's `mind_checkins` table, adopted in place.
//! - Browser part: the 心态 / State of mind tab, a calm-down banner on the Live page on rough days, and the
//!   feature's row in the AI settings.

use std::sync::Arc;

use async_trait::async_trait;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use sealpilot_ai_kit::chat::{self, AskBody};
use sealpilot_ai_kit::mind::{health_days, insights, today, Checkin, CALM_PROMPT, PRESET_TAGS};
use sealpilot_ai_kit::prompts::{
    journal_line, lang_line, lang_of, rules_json, tz_label, RULE_GLOSSARY,
};
use sealpilot_ai_kit::web::{bad, fail, feature_rpcs, now_ms, rules};
use sealpilot_ai_kit::Data;
use sealpilot_core::history::local_day;
use sealpilot_core::query::local_time;
use sealpilot_kernel::events::CheckinSaved;
use sealpilot_kernel::{BoxFuture, CheckinRecord, CheckinStore, Ctx, Manifest, Plugin, Result};
use serde_json::{json, Value};

pub const ID: &str = "ai.mind";

pub struct MindPlugin;

sealpilot_kernel::builtin!(|| Box::new(MindPlugin));

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(MindPlugin)
}

impl Plugin for MindPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            feature_rpcs(&ctx)?;
            let store: Arc<dyn CheckinStore> = Arc::new(Store { ctx: ctx.clone() });
            ctx.provide::<dyn CheckinStore>("mind", store.clone())?;
            let (c1, c2, c3, c4) = (ctx.clone(), ctx.clone(), ctx.clone(), ctx.clone());
            let (s1, s2) = (store.clone(), store);
            ctx.route(
                Router::new()
                    .route(
                        "/mind",
                        get(move || {
                            let ctx = c1.clone();
                            async move { view(&ctx).await.unwrap_or_else(fail) }
                        }),
                    )
                    .route(
                        "/checkin",
                        put(move |Json(c): Json<Checkin>| {
                            let ctx = c2.clone();
                            async move { save(&ctx, c).await.unwrap_or_else(|r| r) }
                        }),
                    )
                    .route(
                        "/ask",
                        post(move |Json(b): Json<AskBody>| {
                            let (ctx, s) = (c3.clone(), s1.clone());
                            async move {
                                let (data, system) = match prepare(&ctx, &b).await {
                                    Ok(p) => p,
                                    Err(r) => return r,
                                };
                                match chat::run(&ctx, &data, Some(s), system, &b.messages, None)
                                    .await
                                {
                                    Ok(a) => Json(chat::answer_json(&a)).into_response(),
                                    Err(e) => fail(e),
                                }
                            }
                        }),
                    )
                    .route(
                        "/ask/stream",
                        post(move |Json(b): Json<AskBody>| {
                            let (ctx, s) = (c4.clone(), s2.clone());
                            async move {
                                match prepare(&ctx, &b).await {
                                    Ok((data, system)) => {
                                        chat::stream(ctx.clone(), data, Some(s), system, b.messages)
                                    }
                                    Err(r) => r,
                                }
                            }
                        }),
                    ),
            )?;
            Ok(())
        })
    }
}

/// The check-ins, newest first.
pub async fn load(ctx: &Ctx, limit: u32) -> anyhow::Result<Vec<Checkin>> {
    let rows = ctx
        .db()
        .fetch_all(
            "SELECT day, ts, mood, sleep, stress, tags, note FROM mind_checkins ORDER BY day DESC LIMIT ?",
            &[json!(limit)],
        )
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let n = |k: &str| r.get(k).and_then(Value::as_i64).unwrap_or(0);
            Checkin {
                day: n("day"),
                ts: n("ts"),
                mood: n("mood"),
                sleep: n("sleep"),
                stress: n("stress"),
                tags: r
                    .get("tags")
                    .and_then(Value::as_str)
                    .and_then(|t| serde_json::from_str(t).ok())
                    .unwrap_or_default(),
                note: r
                    .get("note")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            }
        })
        .collect())
}

struct Store {
    ctx: Ctx,
}

#[async_trait]
impl CheckinStore for Store {
    async fn checkins(&self, limit: u32) -> Result<Vec<CheckinRecord>> {
        Ok(load(&self.ctx, limit.min(10_000))
            .await?
            .iter()
            .map(CheckinRecord::from)
            .collect())
    }

    async fn enabled(&self) -> bool {
        self.ctx.llm().feature().await.is_ok_and(|f| f.on)
    }
}

/// GET /mind.
async fn view(ctx: &Ctx) -> anyhow::Result<Response> {
    let rules = rules(ctx).await?;
    let checkins = load(ctx, 120).await?;
    let data = Data::load(ctx, &rules).await?;
    let health = health_days(ctx, 120).await;
    let day = local_day(now_ms(), rules.tz_offset_min);
    Ok(Json(json!({
        "today": checkins.iter().find(|c| c.day == day),
        "health_today": health.iter().find(|h| h.day == day),
        "recent": checkins.iter().take(30).collect::<Vec<_>>(),
        "insights": insights(&data, &checkins, &health),
        "today_facts": today(&data, None, None, now_ms()),
        "preset_tags": PRESET_TAGS,
    }))
    .into_response())
}

/// PUT /checkin.
async fn save(ctx: &Ctx, mut c: Checkin) -> std::result::Result<Response, Response> {
    c.tags = c
        .tags
        .iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .fold(Vec::new(), |mut v, t| {
            if !v.contains(&t) {
                v.push(t);
            }
            v
        });
    c.note = c.note.trim().to_string();
    let p = c.problems();
    if !p.is_empty() {
        return Err((
            axum::http::StatusCode::BAD_REQUEST,
            Json(json!({"error": p.join("; "), "details": {"problems": p}})),
        )
            .into_response());
    }
    let rules = rules(ctx).await.map_err(fail)?;
    c.ts = now_ms();
    c.day = local_day(c.ts, rules.tz_offset_min);
    ctx.db()
        .execute(
            "INSERT INTO mind_checkins (day, ts, mood, sleep, stress, tags, note) VALUES (?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (day) DO UPDATE SET ts = excluded.ts, mood = excluded.mood, sleep = excluded.sleep, \
             stress = excluded.stress, tags = excluded.tags, note = excluded.note",
            &[
                json!(c.day),
                json!(c.ts),
                json!(c.mood),
                json!(c.sleep),
                json!(c.stress),
                json!(serde_json::to_string(&c.tags).unwrap_or_else(|_| "[]".into())),
                json!(c.note),
            ],
        )
        .await
        .map_err(fail)?;
    if let Err(e) = ctx
        .emit(CheckinSaved {
            day: sealpilot_core::query::day_string(c.day),
        })
        .await
    {
        tracing::warn!(plugin = ID, error = %e, "checkin.saved not emitted");
    }
    Ok(Json(c).into_response())
}

/// The calm-down coach's system prompt, after the checks.
async fn prepare(ctx: &Ctx, b: &AskBody) -> std::result::Result<(Data, String), Response> {
    if let Err(why) = ctx.llm().ready().await {
        return Err(bad(why));
    }
    if let Some(p) = b.problem() {
        return Err(bad(p));
    }
    let rules = rules(ctx).await.map_err(fail)?;
    let data = Data::load(ctx, &rules).await.map_err(fail)?;
    let tz = data.tz;
    let checkins = load(ctx, 1).await.map_err(fail)?;
    let health = health_days(ctx, 1).await;
    let system = format!(
        "{calm}\n\nTimes are local ({tz_name}). Now: {now}.\nToday so far: {today}\nThe user's rules: {rules}\n{glossary}\n\
         {journal}\nUse my_state for their check-ins, iPhone Health figures and how days in each state went. Plain short Markdown at most. {lang}",
        calm = CALM_PROMPT,
        tz_name = tz_label(&rules, tz),
        now = local_time(now_ms(), tz),
        today = today(&data, checkins.first(), health.first(), now_ms()),
        rules = rules_json(&rules),
        glossary = RULE_GLOSSARY,
        journal = journal_line(&data),
        lang = lang_line(lang_of(&b.lang)),
    );
    Ok((data, system))
}

#[cfg(test)]
mod tests {
    sealpilot_kernel::assert_manifest!("plugin.toml");
}
