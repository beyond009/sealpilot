//! `ai.alert-advice`: after a rule alert went out, one short piece of advice as a follow-up.
//!
//! Listens to `rule.broken@1`. The monitor emits it just before it stores and sends the alert, so the plugin
//! waits for the stored alert (a few seconds at most), then asks the model in the background: the alert is never
//! held up. At most the owner's hourly limit of advice; an alert that repeats while its condition lasts gets
//! advice once per 6 hours. The advice is written onto the alert (`write:alerts`) and sent with `ctx.notify()`.

use std::time::Duration;

use sealpilot_ai_kit::prompts::{clip, lang_line, lang_of, rules_json, RULE_GLOSSARY};
use sealpilot_ai_kit::tools::{live_json, summary_json};
use sealpilot_ai_kit::web::{feature_rpcs, now_ms, rules};
use sealpilot_ai_kit::{Data, DAY};
use sealpilot_core::query::{day_string, local_time};
use sealpilot_core::Trip;
use sealpilot_kernel::events::RuleBroken;
use sealpilot_kernel::{
    AlertQuery, AlertRecord, BoxFuture, Ctx, LlmChat, Manifest, NoLlmTools, Notification,
    NotifyLevel, Plugin, Result,
};
use serde_json::{json, Value};

pub const ID: &str = "ai.alert-advice";
const HOUR: i64 = 3_600_000;
/// How long to wait for the monitor to store the alert.
const WAIT: Duration = Duration::from_millis(250);
const TRIES: u32 = 40;

pub struct AdvicePlugin;

sealpilot_kernel::builtin!(|| Box::new(AdvicePlugin));

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(AdvicePlugin)
}

impl Plugin for AdvicePlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            feature_rpcs(&ctx)?;
            ctx.on::<RuleBroken>(|ctx, ev| {
                Box::pin(async move {
                    if ev.rule_id == "order" {
                        return;
                    }
                    // In the background: listeners have a time limit, and the model can be slow.
                    let task = ctx.clone();
                    let since = now_ms() - 120_000;
                    ctx.spawn(async move {
                        if let Err(e) = advise(&task, &ev, since).await {
                            tracing::debug!(plugin = ID, "alert advice: {e:#}");
                        }
                    });
                })
            })?;
            Ok(())
        })
    }
}

/// The stored alert the event is about: the newest of its rule and account, since just before the event.
async fn find(ctx: &Ctx, ev: &RuleBroken, since: i64) -> anyhow::Result<Option<AlertRecord>> {
    for _ in 0..TRIES {
        let rows = ctx
            .journal()
            .alerts(AlertQuery {
                from_ms: Some(since),
                rule: Some(ev.rule_id.clone()),
                with_advice: Some(false),
                limit: Some(20),
                ..Default::default()
            })
            .await?;
        let handled: Vec<i64> = ctx.kv().get("handled").await?.unwrap_or_default();
        if let Some(a) = rows.into_iter().find(|a| {
            (ev.account == 0 || a.account.is_none_or(|x| x == ev.account))
                && !handled.contains(&a.id)
        }) {
            let mut handled = handled;
            handled.push(a.id);
            let n = handled.len();
            handled.drain(..n.saturating_sub(100));
            ctx.kv().set("handled", &handled).await?;
            return Ok(Some(a));
        }
        tokio::time::sleep(WAIT).await;
    }
    Ok(None)
}

async fn advise(ctx: &Ctx, ev: &RuleBroken, since: i64) -> anyhow::Result<()> {
    let f = ctx.llm().feature().await?;
    if ctx.llm().ready().await.is_err() {
        return Ok(());
    }
    let Some(alert) = find(ctx, ev, since).await? else {
        anyhow::bail!("the alert was not stored");
    };
    // The hourly limit: the times advice was given, kept by this plugin.
    let limit = f
        .settings
        .get("alert_hourly_limit")
        .and_then(Value::as_i64)
        .unwrap_or(10);
    let now = now_ms();
    let mut sent: Vec<i64> = ctx.kv().get("sent").await?.unwrap_or_default();
    sent.retain(|t| *t >= now - HOUR);
    if limit <= 0 || sent.len() as i64 >= limit {
        anyhow::bail!("hourly advice limit reached");
    }
    // An alert that repeats while the condition lasts (e.g. equity at the floor) gets advice once per 6 hours.
    let recent = ctx
        .journal()
        .alerts(AlertQuery {
            from_ms: Some(now - 6 * HOUR),
            key: Some(alert.key.clone()),
            with_advice: Some(true),
            limit: Some(5),
            ..Default::default()
        })
        .await?;
    if recent.iter().any(|a| a.id != alert.id) {
        anyhow::bail!("advice already given for this alert recently");
    }
    let rules = rules(ctx).await?;
    let tz = rules.tz_offset_min;
    let detail = alert.message.clone();
    // How this instrument has gone recently, if the alert names one.
    let inst = detail
        .pointer("/pos/base")
        .or_else(|| detail.pointer("/pos/inst"))
        .or_else(|| detail.pointer("/trip/inst"))
        .or_else(|| detail.get("inst"))
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    let history = match &inst {
        Some(i) => {
            let data = Data::load(ctx, &rules).await?;
            let f = sealpilot_core::query::TradeFilter {
                inst: Some(sealpilot_core::trips::base_of(i)),
                from: Some(day_string(sealpilot_core::history::local_day(
                    now - 90 * DAY,
                    tz,
                ))),
                ..Default::default()
            };
            let refs: Vec<&Trip> = (0..data.trips.len())
                .filter(|&k| f.matches(data.trips[k].0, &data.trips[k].1, &data.tags[k], tz))
                .map(|k| &data.trips[k].1)
                .collect();
            summary_json(&refs)
        }
        None => Value::Null,
    };
    let lang = lang_of(&rules.alert_lang);
    let context = json!({
        "alert_rule": alert.rule,
        "alert": detail,
        "time": local_time(alert.ts, tz),
        "open_now": live_json(ctx, tz).await,
        "same_instrument_last_90_days": history,
        "rules": rules_json(&rules),
    });
    let system = format!(
        "You are SealPilot's risk coach. The user's own trading rule was just broken and they got an alert. \
         Give one or two short sentences of practical, calm advice about risk and discipline for this exact situation \
         (for example: place the stop now at a level that keeps the loss within the limit, cut the added size, stop for the day). \
         Plain text, no Markdown. Never predict prices or tell the user which way to trade. {RULE_GLOSSARY} {}",
        lang_line(lang)
    );
    let limit_text = if lang == "zh" {
        "60 个汉字以内"
    } else {
        "under 30 words"
    };
    let prompt = format!("Advice ({limit_text}).\n\nData (JSON):\n{context}");
    sent.push(now);
    ctx.kv().set("sent", &sent).await?;
    let a = ctx
        .llm()
        .chat(LlmChat::single(system, prompt), &NoLlmTools)
        .await?;
    let advice = clip(&a.text, 200);
    if advice.is_empty() {
        return Ok(());
    }
    ctx.journal().set_alert_advice(alert.id, &advice).await?;
    let first = alert.text.lines().next().unwrap_or_default();
    ctx.notify()
        .send(Notification {
            title: "SealPilot AI".into(),
            body: format!("{first}\n💡 {advice}"),
            level: NotifyLevel::Info,
            url: None,
            plugin: String::new(),
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    sealpilot_kernel::assert_manifest!("plugin.toml");
}
