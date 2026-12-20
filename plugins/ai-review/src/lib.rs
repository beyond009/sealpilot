//! `ai.review`: the review of one closed trade.
//!
//! - `GET /api/p/ai.review/review?account=&key=&lang=`: the saved review, or `null`. Reading never asks the model.
//! - `POST /api/p/ai.review/review` `{account, key, lang}`: write (or rewrite) it.
//! - Storage: the app's `ai_notes` table (kind `trade`), adopted in place.
//! - Browser part: the AI review next to the fills on the trades page (`trade.panel`), and the feature's row in
//!   the AI settings.

use axum::extract::Query;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use sealpilot_ai_kit::prompts::{lang_line, lang_of, rules_json, RULE_GLOSSARY};
use sealpilot_ai_kit::tools::{round, summary_json, trade_fills};
use sealpilot_ai_kit::web::{bad, fail, feature_rpcs, now_ms, rules};
use sealpilot_ai_kit::{Data, DAY};
use sealpilot_core::history::dir_name;
use sealpilot_core::query::local_time;
use sealpilot_core::Trip;
use sealpilot_kernel::{BoxFuture, Ctx, LlmChat, Manifest, NoLlmTools, Plugin, Result};
use serde::Deserialize;
use serde_json::{json, Value};

pub const ID: &str = "ai.review";

pub struct ReviewPlugin;

sealpilot_kernel::builtin!(|| Box::new(ReviewPlugin));

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(ReviewPlugin)
}

#[derive(Deserialize)]
pub struct ReviewQuery {
    account: i64,
    key: String,
    #[serde(default)]
    lang: String,
}

impl Plugin for ReviewPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            feature_rpcs(&ctx)?;
            let (c1, c2) = (ctx.clone(), ctx.clone());
            ctx.route(
                Router::new().route(
                    "/review",
                    get(move |Query(q): Query<ReviewQuery>| {
                        let ctx = c1.clone();
                        async move {
                            let r = format!("{}|{}", q.account, q.key);
                            Json(
                                saved(&ctx, "trade", &r, lang_of(&q.lang))
                                    .await
                                    .unwrap_or(Value::Null),
                            )
                        }
                    })
                    .post(move |Json(q): Json<ReviewQuery>| {
                        let ctx = c2.clone();
                        async move { write(&ctx, q).await.unwrap_or_else(|r| r) }
                    }),
                ),
            )?;
            Ok(())
        })
    }
}

async fn saved(ctx: &Ctx, kind: &str, r: &str, lang: &str) -> Option<Value> {
    let row = ctx
        .db()
        .fetch_optional(
            "SELECT text, model, created_at FROM ai_notes WHERE kind = ? AND ref = ? AND lang = ?",
            &[json!(kind), json!(r), json!(lang)],
        )
        .await
        .ok()??;
    Some(
        json!({"text": row.get("text"), "model": row.get("model"), "created_at": row.get("created_at")}),
    )
}

async fn save(ctx: &Ctx, kind: &str, r: &str, lang: &str, text: &str, model: &str) {
    let res = ctx
        .db()
        .execute(
            "INSERT INTO ai_notes (kind, ref, lang, text, model, created_at) VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT (kind, ref, lang) DO UPDATE SET text = excluded.text, model = excluded.model, created_at = excluded.created_at",
            &[json!(kind), json!(r), json!(lang), json!(text), json!(model), json!(now_ms())],
        )
        .await;
    if let Err(e) = res {
        tracing::warn!(plugin = ID, error = %e, "review not saved");
    }
}

async fn write(ctx: &Ctx, q: ReviewQuery) -> std::result::Result<Response, Response> {
    let model = ctx.llm().ready().await.map_err(bad)?;
    let lang = lang_of(&q.lang);
    let rules = rules(ctx).await.map_err(fail)?;
    let data = Data::load(ctx, &rules).await.map_err(fail)?;
    let tz = data.tz;
    let i = data
        .trips
        .iter()
        .position(|(a, t)| *a == q.account && t.key == q.key)
        .ok_or_else(|| {
            (
                axum::http::StatusCode::NOT_FOUND,
                Json(json!({"error": "no such trade"})),
            )
                .into_response()
        })?;
    let (acc, t) = &data.trips[i];
    let fills = trade_fills(ctx, *acc, t, tz).await.map_err(fail)?;
    // The same instrument before this trade, and what happened around it.
    let same: Vec<&Trip> = data
        .trips
        .iter()
        .filter(|(_, x)| x.base == t.base && x.closed_ms < t.opened_ms)
        .map(|(_, x)| x)
        .collect();
    let all_before: Vec<&Trip> = data
        .trips
        .iter()
        .filter(|(_, x)| x.closed_ms < t.opened_ms)
        .map(|(_, x)| x)
        .collect();
    let around: Vec<Value> = (0..data.trips.len())
        .filter(|&j| j != i)
        .filter(|&j| {
            let x = &data.trips[j].1;
            x.closed_ms >= t.opened_ms - DAY && x.opened_ms <= t.closed_ms + 6 * 3_600_000
        })
        .take(30)
        .map(|j| {
            let (a, x) = &data.trips[j];
            json!({"account_id": a, "inst": x.inst, "dir": dir_name(x.dir),
                "opened": local_time(x.opened_ms, tz), "closed": local_time(x.closed_ms, tz),
                "net_usd": round(x.net, 2), "rules_broken": data.tags[j]})
        })
        .collect();
    let context = json!({
        "trade": data.row(i),
        "fills": fills,
        "rules": rules_json(&rules),
        "earlier_trades_same_asset": summary_json(&same),
        "all_earlier_trades": summary_json(&all_before),
        "other_trades_from_a_day_before_to_6h_after": around,
    });
    let system = format!(
        "You are SealPilot's trade reviewer. You review one closed crypto futures trade of the user, from their own data. \
         Be specific and honest, like a good trading coach; refer to the actual times, prices and amounts. \
         State only what the data shows. Where it is silent (no fills, no note, why the user entered), say so in a few words \
         instead of assuming; credit a good trade without inventing faults. \
         The rules this trade broke are the ones in its rules_broken; the daily loss limit counts closed results per local calendar day. \
         planned_risk_usd and result_r use the trade's largest size, after any adds. \
         Do not predict prices or tell the user to buy or sell. {RULE_GLOSSARY} {}",
        lang_line(lang)
    );
    let limit = if lang == "zh" {
        "500 个汉字以内"
    } else {
        "under 250 words in all; count them"
    };
    let prompt = format!(
        "Review this trade. Sections (short Markdown headings): \
         **What happened** (2-3 sentences from the fills: entries, adds, exits, timing); \
         **Rules** (which of the user's rules it broke and what that cost, or that it kept them); \
         **Done well** and **To improve** (1-3 bullets each, concrete); \
         **Compared with your history** (one or two lines using the summaries). \
         Length: {limit}. Short sentences; one point per bullet.\n\nData (JSON):\n{context}"
    );
    let ans = ctx
        .llm()
        .chat(LlmChat::single(system, prompt), &NoLlmTools)
        .await
        .map_err(fail)?;
    let rf = format!("{acc}|{}", t.key);
    save(ctx, "trade", &rf, lang, &ans.text, &model).await;
    Ok(Json(saved(ctx, "trade", &rf, lang).await.unwrap_or(Value::Null)).into_response())
}

#[cfg(test)]
mod tests {
    sealpilot_kernel::assert_manifest!("plugin.toml");
}
