//! `ai.chat`: ask about your own trading history.
//!
//! - `POST /api/p/ai.chat/ask/stream`: newline-delimited JSON, `tool` and `tool_done` lines per lookup, `delta`
//!   lines as the model writes, then `answer` or `error` (see `sealpilot_ai_kit::chat`). Closing the page closes
//!   the model request. `POST /api/p/ai.chat/ask`: the answer as one JSON object.
//! - The model reads through the history tools only (trades, fills, alerts, open positions, notes and tags, and
//!   state check-ins when the owner turned those on). Account labels never reach it: the kernel masks them in
//!   what this plugin reads, and its privacy filter runs on the request and on every tool result.
//! - Browser part: the 问答 / Ask tab (`ai.tab`) and the feature's row in the AI settings (`settings.section`).

use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use sealpilot_ai_kit::chat::{self, AskBody};
use sealpilot_ai_kit::prompts::{
    accounts_json, journal_line, lang_line, lang_of, rules_json, tz_label, RULE_GLOSSARY,
};
use sealpilot_ai_kit::web::{bad, fail, feature_rpcs, now_ms, rules};
use sealpilot_ai_kit::Data;
use sealpilot_core::query::local_time;
use sealpilot_kernel::{BoxFuture, Ctx, Manifest, Plugin, Result};
use serde_json::Value;

pub const ID: &str = "ai.chat";

pub struct ChatPlugin;

sealpilot_kernel::builtin!(|| Box::new(ChatPlugin));

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(ChatPlugin)
}

impl Plugin for ChatPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            feature_rpcs(&ctx)?;
            let (c1, c2) = (ctx.clone(), ctx.clone());
            ctx.route(
                Router::new()
                    .route(
                        "/ask",
                        post(move |Json(b): Json<AskBody>| {
                            let ctx = c1.clone();
                            async move { ask(&ctx, b).await }
                        }),
                    )
                    .route(
                        "/ask/stream",
                        post(move |Json(b): Json<AskBody>| {
                            let ctx = c2.clone();
                            async move { ask_stream(&ctx, b).await }
                        }),
                    ),
            )?;
            Ok(())
        })
    }
}

/// Everything a turn needs, checked before any model request.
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
    let first = data.trips.iter().map(|(_, t)| t.closed_ms).min();
    let last = data.trips.iter().map(|(_, t)| t.closed_ms).max();
    let system = format!(
        "You are SealPilot's trading analyst. The user trades crypto perpetual futures and asks about their own history.\n\
         Use the tools to look up figures; never guess or invent numbers. If the data cannot answer, say so.\n\
         Results are in USD; \"net\" is after fees and funding. Times are local ({tz_name}). Now: {now}.\n\
         Closed trades on record: {n}, from {first} to {last}. Accounts (refer to them by id): {accounts}\n\
         {journal}\n\
         The user's rules: {rules}\n{glossary}\n\
         Answer the question directly first, with the key figures, then at most a few lines of explanation; \
         keep the whole answer under about 200 words (Chinese: 400 字) unless the user asks for detail. \
         When useful, point out a pattern and one concrete thing to try. Use short Markdown (bold, lists); no tables wider than 4 columns. \
         Do not give price predictions or tell the user to buy or sell anything. \
         You can only read; you cannot change settings. If the user wants to set or change their rules, answer from the data, \
         then tell them the AI page's \"Tailor rules\" (定制规则) tab proposes rule values from their history for them to apply. {lang}",
        tz_name = tz_label(&rules, tz),
        now = local_time(now_ms(), tz),
        n = data.trips.len(),
        first = first.map(|t| local_time(t, tz)).unwrap_or_else(|| "-".into()),
        last = last.map(|t| local_time(t, tz)).unwrap_or_else(|| "-".into()),
        accounts = accounts_json(ctx, &data).await,
        journal = journal_line(&data),
        rules = rules_json(&rules),
        glossary = RULE_GLOSSARY,
        lang = lang_line(lang_of(&b.lang)),
    );
    Ok((data, system))
}

async fn ask(ctx: &Ctx, b: AskBody) -> Response {
    let (data, system) = match prepare(ctx, &b).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    match chat::run(ctx, &data, None, system, &b.messages, None).await {
        Ok(a) => Json(chat::answer_json(&a)).into_response(),
        Err(e) => fail(e),
    }
}

async fn ask_stream(ctx: &Ctx, b: AskBody) -> Response {
    let (data, system) = match prepare(ctx, &b).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    chat::stream(ctx.clone(), data, None, system, b.messages)
}

#[cfg(test)]
mod tests {
    sealpilot_kernel::assert_manifest!("plugin.toml");
}
