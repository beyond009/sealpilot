//! `ai.weekly`: the weekly review.
//!
//! - Once a week, on the owner's chosen day at the daily report time, the review of the past 7 local days goes
//!   to every notification channel (`ctx.notify()`). The day it last went out is kept in the app's
//!   `settings` row `last_weekly_day`, taken over in place.
//! - `POST /api/p/ai.weekly/weekly` `{send}`: write it now (and, with `send`, deliver it).
//! - Browser part: the feature's row in the AI settings, with the day picker and "preview" / "send now".

use std::collections::BTreeMap;
use std::time::Duration;

use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use sealpilot_ai_kit::prompts::{clip, lang_line, lang_of, rules_json, RULE_GLOSSARY};
use sealpilot_ai_kit::tools::{round, summary_json};
use sealpilot_ai_kit::web::{fail, feature_rpcs, now_ms, rules};
use sealpilot_ai_kit::{Data, DAY};
use sealpilot_core::live::day_start;
use sealpilot_core::query::{day_string, group};
use sealpilot_core::stats::summary;
use sealpilot_core::Trip;
use sealpilot_kernel::{
    AlertQuery, BoxFuture, Ctx, LlmChat, LlmFailure, Manifest, NoLlmTools, Notification,
    NotifyLevel, Plugin, Result,
};
use serde::Deserialize;
use serde_json::{json, Value};

pub const ID: &str = "ai.weekly";

pub struct WeeklyPlugin;

sealpilot_kernel::builtin!(|| Box::new(WeeklyPlugin));

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(WeeklyPlugin)
}

#[derive(Deserialize)]
struct WeeklyBody {
    #[serde(default)]
    send: bool,
}

impl Plugin for WeeklyPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            feature_rpcs(&ctx)?;
            let c1 = ctx.clone();
            ctx.route(Router::new().route(
                "/weekly",
                post(move |Json(b): Json<WeeklyBody>| {
                    let ctx = c1.clone();
                    async move { now(&ctx, b.send).await.unwrap_or_else(fail) }
                }),
            ))?;
            ctx.every(Duration::from_secs(60), |ctx| {
                Box::pin(async move {
                    if let Err(e) = due(&ctx).await {
                        tracing::warn!(plugin = ID, "weekly review: {e:#}");
                    }
                })
            });
            Ok(())
        })
    }
}

async fn now(ctx: &Ctx, send: bool) -> anyhow::Result<Response> {
    let (title, text) = text(ctx, now_ms()).await?;
    let delivered = if send {
        deliver(ctx, &title, &text).await
    } else {
        0
    };
    Ok(Json(json!({"title": title, "text": text, "delivered": delivered})).into_response())
}

async fn deliver(ctx: &Ctx, title: &str, text: &str) -> usize {
    match ctx
        .notify()
        .send(Notification {
            title: title.to_string(),
            body: format!("{title}\n\n{text}"),
            level: NotifyLevel::Info,
            url: None,
            plugin: String::new(),
        })
        .await
    {
        Ok(r) => r.delivered.len(),
        Err(e) => {
            tracing::warn!(plugin = ID, "weekly review not delivered: {e:#}");
            0
        }
    }
}

/// Sends the review once a week, on the chosen day at the daily report time.
async fn due(ctx: &Ctx) -> anyhow::Result<()> {
    let f = ctx.llm().feature().await?;
    if !f.on {
        return Ok(());
    }
    let rules = rules(ctx).await?;
    let Some(at) = rules.report_minute() else {
        return Ok(());
    };
    let now = now_ms();
    let tz = rules.tz_offset_min;
    let day = day_start(now, tz);
    let weekday = (sealpilot_core::history::local_day(now, tz) + 3).rem_euclid(7) + 1;
    let want = f
        .settings
        .get("weekly_day")
        .and_then(Value::as_i64)
        .unwrap_or(7);
    if weekday != want || (now - day) / 60_000 < at {
        return Ok(());
    }
    let last = ctx.legacy_setting("last_weekly_day")?;
    if last.get().await?.as_deref() == Some(day.to_string().as_str()) {
        return Ok(());
    }
    // Mark first: a failure is not retried every minute.
    last.set(&day.to_string()).await?;
    let ctx = ctx.clone();
    let task = ctx.clone();
    ctx.spawn(async move {
        match text(&task, now).await {
            Ok((title, text)) => {
                deliver(&task, &title, &text).await;
            }
            Err(e) => tracing::warn!(plugin = ID, "weekly review: {e:#}"),
        }
    });
    Ok(())
}

/// The review of the 7 local days before `now`'s day (or of the week so far when `now` is late in it).
async fn text(ctx: &Ctx, now: i64) -> anyhow::Result<(String, String)> {
    if let Err(why) = ctx.llm().ready().await {
        return Err(LlmFailure::NotReady(why).into());
    }
    let rules = rules(ctx).await?;
    let data = Data::load(ctx, &rules).await?;
    let tz = data.tz;
    let end = day_start(now, tz) + DAY;
    let start = end - 7 * DAY;
    let week: Vec<usize> = (0..data.trips.len())
        .filter(|&i| (start..end).contains(&data.trips[i].1.closed_ms))
        .collect();
    let refs: Vec<&Trip> = week.iter().map(|&i| &data.trips[i].1).collect();
    let rows: Vec<(i64, &Trip, &[&str])> = week
        .iter()
        .map(|&i| (data.trips[i].0, &data.trips[i].1, data.tags[i].as_slice()))
        .collect();
    let groups = |by: &str| -> Value {
        json!(group(&rows, by, tz)
            .unwrap_or_default()
            .into_iter()
            .map(|g| json!({"group": g.key, "trades": g.s.n, "win_rate": round(g.s.win_rate, 2), "net_usd": round(g.s.net, 2)}))
            .collect::<Vec<_>>())
    };
    let prev: Vec<&Trip> = data
        .trips
        .iter()
        .filter(|(_, t)| (start - 28 * DAY..start).contains(&t.closed_ms))
        .map(|(_, t)| t)
        .collect();
    let mut worst = week.clone();
    worst.sort_by(|a, b| data.trips[*a].1.net.total_cmp(&data.trips[*b].1.net));
    let worst: Vec<Value> = worst.iter().take(5).map(|&i| data.row(i)).collect();
    let mut alerts: BTreeMap<String, i64> = BTreeMap::new();
    for a in ctx
        .journal()
        .alerts(AlertQuery {
            from_ms: Some(start),
            to_ms: Some(end),
            exclude_rules: vec!["order".into()],
            limit: Some(10_000),
            ..Default::default()
        })
        .await?
    {
        *alerts.entry(a.rule).or_default() += 1;
    }
    let lang = lang_of(&rules.alert_lang);
    let period = format!(
        "{} – {}",
        day_string(sealpilot_core::history::local_day(start, tz)),
        day_string(sealpilot_core::history::local_day(end - 1, tz))
    );
    let context = json!({
        "period": period,
        "week": summary_json(&refs),
        "by_instrument": groups("instrument"),
        "by_day": groups("day"),
        "by_hold_time": groups("hold"),
        "by_rule_broken": groups("rule"),
        "worst_trades": worst,
        "alerts": alerts,
        "previous_4_weeks": summary_json(&prev),
        "previous_4_weeks_per_week_avg_net_usd": round(summary(&prev).net / 4.0, 2),
        "rules": rules_json(&rules),
    });
    let system = format!(
        "You are SealPilot's trading coach writing the user's weekly review from their own data. \
         Plain text for a chat app: short lines, simple bullets with \"•\", no Markdown headings or tables. \
         Do not predict prices or tell the user to buy or sell. {RULE_GLOSSARY} {}",
        lang_line(lang)
    );
    let limit = if lang == "zh" {
        "600 个汉字以内"
    } else {
        "under 250 words"
    };
    let prompt = format!(
        "Write the weekly review ({limit}): first line the week's result in one sentence with the key numbers and how it \
         compares with the previous 4 weeks; then 2-4 bullets on what drove it (instruments, hold times, days, rule breaks and \
         what they cost); then 1-2 bullets with concrete goals for next week.\n\nData (JSON):\n{context}"
    );
    let ans = ctx
        .llm()
        .chat(LlmChat::single(system, prompt), &NoLlmTools)
        .await?;
    let title = if lang == "zh" {
        format!("SealPilot 周复盘 {period}")
    } else {
        format!("SealPilot weekly review {period}")
    };
    let text = clip(&ans.text, 1800);
    if let Err(e) = ctx
        .kv()
        .set(
            "last_review",
            &json!({"period": period, "lang": lang, "text": text, "at": now_ms()}),
        )
        .await
    {
        tracing::warn!(plugin = ID, error = %e, "weekly review not kept");
    }
    Ok((title, text))
}

#[cfg(test)]
mod tests {
    sealpilot_kernel::assert_manifest!("plugin.toml");
}
