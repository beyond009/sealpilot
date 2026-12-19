//! `ai.coach` (定制规则): rule settings that fit the owner's own history.
//!
//! - `POST /api/p/ai.coach/suggest` `{lang, instruction?, previous?}`: SealPilot works out the facts, the model
//!   turns them into a proposal, and every proposed value is checked against the real settings before it is
//!   shown. Nothing is written.
//! - `GET /api/p/ai.coach/rules`: the current rules (to show "from → to").
//! - `POST /api/p/ai.coach/apply` `{changes: [{field, to}]}`: the changes the owner picked and confirmed, checked
//!   again and saved through the kernel (`write:rules`), as an edit on the Rules page would be.

use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use sealpilot_ai_kit::coach::{apply, check, json_in, prompt, system_prompt};
use sealpilot_ai_kit::web::{bad, fail, feature_rpcs, now_ms, rules};
use sealpilot_ai_kit::Data;
use sealpilot_kernel::{BoxFuture, Ctx, LlmChat, Manifest, NoLlmTools, Plugin, Result};
use serde::Deserialize;
use serde_json::{json, Value};

pub const ID: &str = "ai.coach";

pub struct CoachPlugin;

sealpilot_kernel::builtin!(|| Box::new(CoachPlugin));

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(CoachPlugin)
}

#[derive(Deserialize)]
pub struct SuggestBody {
    #[serde(default)]
    lang: String,
    /// A follow-up from the owner ("the loss cap is too tight"), with the proposal it refers to.
    #[serde(default)]
    instruction: String,
    #[serde(default)]
    previous: Option<Value>,
}

#[derive(Deserialize)]
pub struct ApplyBody {
    changes: Vec<Value>,
}

impl Plugin for CoachPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            feature_rpcs(&ctx)?;
            let (c1, c2, c3) = (ctx.clone(), ctx.clone(), ctx.clone());
            ctx.route(
                Router::new()
                    .route(
                        "/suggest",
                        post(move |Json(b): Json<SuggestBody>| {
                            let ctx = c1.clone();
                            async move { suggest(&ctx, b).await.unwrap_or_else(|r| r) }
                        }),
                    )
                    .route(
                        "/rules",
                        get(move || {
                            let ctx = c2.clone();
                            async move {
                                match ctx.journal().rules().await {
                                    Ok(v) => Json(v).into_response(),
                                    Err(e) => fail(e),
                                }
                            }
                        }),
                    )
                    .route(
                        "/apply",
                        post(move |Json(b): Json<ApplyBody>| {
                            let ctx = c3.clone();
                            async move { save(&ctx, b).await.unwrap_or_else(fail) }
                        }),
                    ),
            )?;
            Ok(())
        })
    }
}

async fn suggest(ctx: &Ctx, b: SuggestBody) -> std::result::Result<Response, Response> {
    let model = ctx.llm().ready().await.map_err(bad)?;
    if b.instruction.chars().count() > 1000 {
        return Err(bad("the request is too long"));
    }
    let rules = rules(ctx).await.map_err(fail)?;
    let data = Data::load(ctx, &rules).await.map_err(fail)?;
    if data.trips.len() < 10 {
        return Err(bad(if b.lang == "zh" {
            "已平仓交易少于 10 笔，还不足以据此定制规则。"
        } else {
            "Fewer than 10 closed trades: not enough history to tailor rules yet."
        }));
    }
    let lang = if b.lang == "zh" { "zh" } else { "en" };
    let ans = ctx
        .llm()
        .chat(
            LlmChat::single(
                system_prompt(lang),
                prompt(&rules, &data, &b.instruction, b.previous.as_ref()),
            ),
            &NoLlmTools,
        )
        .await
        .map_err(fail)?;
    let v = json_in(&ans.text).ok_or_else(|| {
        (
            axum::http::StatusCode::BAD_GATEWAY,
            Json(json!({"error": "the model did not return a proposal: try again"})),
        )
            .into_response()
    })?;
    let proposed = v
        .get("changes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let (changes, rejected) = check(&rules, &proposed);
    Ok(Json(json!({
        "summary": v.get("summary").and_then(Value::as_str).unwrap_or("").trim(),
        "changes": changes.iter().map(|c| json!({"field": c.field, "from": c.from, "to": c.to, "reason": c.reason})).collect::<Vec<_>>(),
        "rejected": rejected,
        "trades": data.trips.len(),
        "model": model,
        "created_at": now_ms(),
    }))
    .into_response())
}

/// Saves the changes the owner confirmed.
async fn save(ctx: &Ctx, b: ApplyBody) -> anyhow::Result<Response> {
    if b.changes.is_empty() || b.changes.len() > 32 {
        return Ok(bad("pick between 1 and 32 changes"));
    }
    let rules = rules(ctx).await?;
    let (next, rejected) = apply(&rules, &b.changes);
    if !rejected.is_empty() {
        return Ok((
            axum::http::StatusCode::BAD_REQUEST,
            Json(json!({"error": "some changes are no longer valid", "details": rejected})),
        )
            .into_response());
    }
    let saved = ctx
        .journal()
        .set_rules(serde_json::to_value(&next)?)
        .await?;
    Ok(Json(saved).into_response())
}

#[cfg(test)]
mod tests {
    sealpilot_kernel::assert_manifest!("plugin.toml");
}
