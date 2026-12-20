//! `ai.precedent` (前车之鉴): when a position opens, the past trades opened in the most similar situation, and
//! how they went.
//!
//! - Listens to `trade.opened@1`. A position seen more than 15 minutes after it opened (a restart, a new
//!   account) gets no note. Each opening is judged once (`ai_precedents`, adopted in place, unique by position
//!   key); when its look-alikes went clearly worse than usual, a note goes out (at most 6 an hour) with
//!   `ctx.notify()`, with one sentence from the model when it answers within 20 seconds.
//! - `GET /api/p/ai.precedent/precedents`: the latest openings judged. `POST …/preview`: what the positions
//!   open now would get, without storing or sending anything (and without the model).

use std::time::Duration;

use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use sealpilot_ai_kit::precedent::{judge, render, History, Precedent, FRESH_MS, HOURLY};
use sealpilot_ai_kit::prompts::lang_line;
use sealpilot_ai_kit::web::{bad, fail, feature_rpcs, now_ms, rules};
use sealpilot_ai_kit::Data;
use sealpilot_core::{Dir, RuleSettings};
use sealpilot_kernel::events::{self, TradeOpened};
use sealpilot_kernel::{
    BoxFuture, Ctx, LiveViewPosition, LlmChat, Manifest, NoLlmTools, Notification, NotifyLevel,
    Plugin, Result,
};
use serde_json::{json, Value};

pub const ID: &str = "ai.precedent";

pub struct PrecedentPlugin;

sealpilot_kernel::builtin!(|| Box::new(PrecedentPlugin));

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(PrecedentPlugin)
}

impl Plugin for PrecedentPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            feature_rpcs(&ctx)?;
            ctx.on::<TradeOpened>(|ctx, ev| {
                Box::pin(async move {
                    if now_ms() - ev.opened_ms > FRESH_MS {
                        return;
                    }
                    let task = ctx.clone();
                    ctx.spawn(async move {
                        if let Err(e) = on_open(&task, &ev).await {
                            tracing::debug!(plugin = ID, "precedent: {e:#}");
                        }
                    });
                })
            })?;
            let (c1, c2) = (ctx.clone(), ctx.clone());
            ctx.route(
                Router::new()
                    .route(
                        "/precedents",
                        get(move || {
                            let ctx = c1.clone();
                            async move { list(&ctx).await.unwrap_or_else(fail) }
                        }),
                    )
                    .route(
                        "/preview",
                        post(move || {
                            let ctx = c2.clone();
                            async move { preview(&ctx).await.unwrap_or_else(|r| r) }
                        }),
                    ),
            )?;
            Ok(())
        })
    }
}

fn core_dir(d: events::Dir) -> Dir {
    match d {
        events::Dir::Long => Dir::Long,
        events::Dir::Short => Dir::Short,
    }
}

/// The positions open now, from the monitor's last check.
async fn open_now(ctx: &Ctx) -> Vec<LiveViewPosition> {
    match ctx.journal().live().await {
        Ok(Some(v)) => v
            .positions
            .into_iter()
            .filter(|p| p.closed_ms.is_none())
            .collect(),
        _ => Vec::new(),
    }
}

/// One opening, judged against the history; `live` is every position open now.
fn judge_one(
    h: &History,
    rules: &RuleSettings,
    p: &LiveViewPosition,
    live: &[LiveViewPosition],
) -> Precedent {
    let open = live
        .iter()
        .filter(|o| o.key != p.key && o.dir == p.dir && o.opened_ms <= p.opened_ms)
        .count();
    let m = h.moment(
        &p.base,
        core_dir(p.dir),
        p.opened_ms,
        open,
        p.notional.max(p.max_notional),
    );
    judge(h, p.account, m, p.opened_ms, rules)
}

async fn on_open(ctx: &Ctx, ev: &TradeOpened) -> anyhow::Result<()> {
    if ctx.llm().ready().await.is_err() {
        return Ok(());
    }
    let rules = rules(ctx).await?;
    let live = open_now(ctx).await;
    // The event's key is the monitor's `<account>|<inst>|<dir>|<opened_ms>`.
    let pos_key = ev.key.clone();
    let me = live
        .iter()
        .find(|p| format!("{}|{}", p.key, p.opened_ms) == pos_key)
        .cloned()
        .unwrap_or_else(|| LiveViewPosition {
            key: pos_key
                .rsplit_once('|')
                .map(|(k, _)| k.to_string())
                .unwrap_or_default(),
            account: ev.account,
            inst: pos_key.split('|').nth(1).unwrap_or(&ev.base).to_string(),
            base: ev.base.clone(),
            dir: ev.dir,
            opened_ms: ev.opened_ms,
            entry: ev.entry_px,
            mark: ev.entry_px,
            qty: ev.qty,
            notional: ev.notional,
            max_notional: ev.notional,
            upl: 0.0,
            stop_frac: 0.0,
            stop_loss: 0.0,
            leverage: ev.leverage,
            closed_ms: None,
        });
    let data = Data::load(ctx, &rules).await?;
    let h = History::new(&data);
    let p = judge_one(&h, &rules, &me, &live);
    let now = now_ms();
    let stored = ctx
        .db()
        .execute(
            "INSERT OR IGNORE INTO ai_precedents (ts, pos_key, account_id, base, dir, opened_ms, result) VALUES (?, ?, ?, ?, ?, ?, ?)",
            &[
                json!(now),
                json!(pos_key),
                json!(ev.account),
                json!(p.base),
                json!(p.dir),
                json!(ev.opened_ms),
                json!(serde_json::to_string(&p)?),
            ],
        )
        .await?;
    if stored == 0 || !p.bad {
        return Ok(());
    }
    let hour = ctx
        .db()
        .fetch_optional(
            "SELECT COUNT(*) AS n FROM ai_precedents WHERE sent = 1 AND ts >= ?",
            &[json!(now - 3_600_000)],
        )
        .await?
        .and_then(|r| r.get("n").and_then(Value::as_i64))
        .unwrap_or(0);
    if hour >= HOURLY {
        return Ok(());
    }
    let lang = if rules.alert_lang == "zh" { "zh" } else { "en" };
    let mut text = render(&p, lang);
    if let Some(line) = takeaway(ctx, &p, lang).await {
        text += &format!("\n💡 {line}");
    }
    ctx.db()
        .execute(
            "UPDATE ai_precedents SET sent = 1, text = ? WHERE pos_key = ?",
            &[json!(text), json!(pos_key)],
        )
        .await?;
    ctx.notify()
        .send(Notification {
            title: "SealPilot".into(),
            body: text,
            level: NotifyLevel::Warn,
            url: None,
            plugin: String::new(),
        })
        .await?;
    Ok(())
}

/// One sentence from the model on what to do about risk now. None if it fails or is slow: the note goes out
/// without it.
async fn takeaway(ctx: &Ctx, p: &Precedent, lang: &str) -> Option<String> {
    let system = format!(
        "You are SealPilot's risk coach. The user just opened a crypto futures position, and their own history shows \
         that trades opened in a similar situation went badly. In one short, calm sentence, say what to do about risk \
         right now (for example: size down, set the stop at the planned loss, wait out the cool-down). \
         Plain text. Never predict prices or tell them to close or which way to trade. {}",
        lang_line(lang)
    );
    let limit = if lang == "zh" {
        "40 个汉字以内"
    } else {
        "under 25 words"
    };
    let mut facts = serde_json::to_value(p).ok()?;
    facts.as_object_mut()?.remove("account_id");
    let prompt = format!("One sentence ({limit}).\n\nFacts (JSON):\n{facts}");
    let r = tokio::time::timeout(
        Duration::from_secs(20),
        ctx.llm().chat(LlmChat::single(system, prompt), &NoLlmTools),
    )
    .await
    .ok()?;
    let t = r.ok()?.text;
    let t = t.trim().lines().next().unwrap_or_default().trim();
    (!t.is_empty()).then(|| clip(t, 200))
}

/// At most `max` characters, cut at a word boundary when the text is longer (Chinese has none: cut at `max`).
fn clip(t: &str, max: usize) -> String {
    if t.chars().count() <= max {
        return t.to_string();
    }
    let cut: String = t.chars().take(max).collect();
    let at = cut.rfind(char::is_whitespace).filter(|&i| i > max / 2);
    format!("{}…", at.map_or(cut.as_str(), |i| &cut[..i]).trim_end())
}

/// GET /precedents: the latest openings judged, newest first.
async fn list(ctx: &Ctx) -> anyhow::Result<Response> {
    let rows = ctx
        .db()
        .fetch_all(
            "SELECT id, ts, base, dir, opened_ms, sent, result, text FROM ai_precedents ORDER BY ts DESC LIMIT 30",
            &[],
        )
        .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let g = |k: &str| r.get(k).cloned().unwrap_or(Value::Null);
            json!({"id": g("id"), "ts": g("ts"), "base": g("base"), "dir": g("dir"), "opened_ms": g("opened_ms"),
                "sent": r.get("sent").and_then(Value::as_i64).unwrap_or(0) != 0,
                "result": r.get("result").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok()).unwrap_or(Value::Null),
                "text": g("text")})
        })
        .collect();
    Ok(Json(json!({"items": items})).into_response())
}

/// POST /preview.
async fn preview(ctx: &Ctx) -> std::result::Result<Response, Response> {
    let f = ctx.llm().feature().await.map_err(fail)?;
    if !f.on {
        return Err(bad("turn on \"Been here before\" in the AI settings first"));
    }
    let rules = rules(ctx).await.map_err(fail)?;
    let live = open_now(ctx).await;
    let data = Data::load(ctx, &rules).await.map_err(fail)?;
    let h = History::new(&data);
    let lang = if rules.alert_lang == "zh" { "zh" } else { "en" };
    let items: Vec<Value> = live
        .iter()
        .map(|p| {
            let r = judge_one(&h, &rules, p, &live);
            json!({"text": render(&r, lang), "result": r})
        })
        .collect();
    Ok(Json(json!({"items": items, "open": live.len()})).into_response())
}

#[cfg(test)]
mod tests {
    use super::clip;

    sealpilot_kernel::assert_manifest!("plugin.toml");

    #[test]
    fn a_long_takeaway_is_cut_between_words() {
        assert_eq!(clip("Set the stop now.", 200), "Set the stop now.");
        let long = "Similar SOL longs right after a win went 4 for 15, so trim this one back to your normal size and set the planned stop before anything else today please";
        let c = clip(long, 120);
        assert!(c.ends_with('…') && c.chars().count() <= 121, "{c}");
        assert!(long.starts_with(c.trim_end_matches('…')), "{c}");
        assert!(!c.trim_end_matches('…').ends_with(' '));
        assert_eq!(clip("先设好止损再说", 4), "先设好止…");
    }
}
