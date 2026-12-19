//! `ai.daily`: a short note at the end of the daily report.
//!
//! The app's report asks the `daily-note` service (provided here as `daily-note:ai`) when it writes the report;
//! with the feature off, the model failing or this plugin disabled, the report goes out without a note.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use sealpilot_ai_kit::prompts::{clip, lang_line, lang_of, rules_json, RULE_GLOSSARY};
use sealpilot_ai_kit::tools::{live_json, summary_json};
use sealpilot_ai_kit::web::{feature_rpcs, rules};
use sealpilot_ai_kit::{Data, DAY};
use sealpilot_core::live::day_start;
use sealpilot_core::query::day_string;
use sealpilot_core::Trip;
use sealpilot_kernel::{
    AlertQuery, BoxFuture, Ctx, DailyNote, LlmChat, Manifest, NoLlmTools, Plugin, Result,
};
use serde_json::{json, Value};

pub const ID: &str = "ai.daily";

pub struct DailyPlugin;

sealpilot_kernel::builtin!(|| Box::new(DailyPlugin));

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(DailyPlugin)
}

impl Plugin for DailyPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            feature_rpcs(&ctx)?;
            let note: Arc<dyn DailyNote> = Arc::new(Note { ctx: ctx.clone() });
            ctx.provide::<dyn DailyNote>("ai", note)?;
            Ok(())
        })
    }
}

struct Note {
    ctx: Ctx,
}

#[async_trait]
impl DailyNote for Note {
    async fn note(&self, now: i64) -> Option<String> {
        match note(&self.ctx, now).await {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!(plugin = ID, "ai daily note: {e:#}");
                None
            }
        }
    }
}

/// The note for the local day of `now`, or None when the feature is off.
pub async fn note(ctx: &Ctx, now: i64) -> anyhow::Result<Option<String>> {
    if ctx.llm().ready().await.is_err() {
        return Ok(None);
    }
    let rules = rules(ctx).await?;
    let data = Data::load(ctx, &rules).await?;
    let tz = data.tz;
    let day = day_start(now, tz);
    let today: Vec<Value> = (0..data.trips.len())
        .filter(|&i| data.trips[i].1.closed_ms >= day)
        .map(|i| {
            let mut v = data.row(i);
            if let Value::Object(m) = &mut v {
                m.remove("key");
            }
            v
        })
        .take(80)
        .collect();
    let month: Vec<&Trip> = data
        .trips
        .iter()
        .filter(|(_, t)| t.closed_ms >= now - 30 * DAY)
        .map(|(_, t)| t)
        .collect();
    let mut alerts: BTreeMap<String, i64> = BTreeMap::new();
    for a in ctx
        .journal()
        .alerts(AlertQuery {
            from_ms: Some(day),
            exclude_rules: vec!["order".into()],
            limit: Some(10_000),
            ..Default::default()
        })
        .await
        .unwrap_or_default()
    {
        *alerts.entry(a.rule).or_default() += 1;
    }
    let lang = lang_of(&rules.alert_lang);
    let context = json!({
        "date": day_string(sealpilot_core::history::local_day(now, tz)),
        "closed_today": today,
        "alerts_today": alerts,
        "open_now": live_json(ctx, tz).await,
        "last_30_days": summary_json(&month),
        "rules": rules_json(&rules),
    });
    let system = format!(
        "You are SealPilot's trading coach writing a note at the end of the user's trading day, from their own data. \
         Plain text for a chat app: no Markdown, no headings. Do not predict prices or tell the user to buy or sell. {RULE_GLOSSARY} {}",
        lang_line(lang)
    );
    let limit = if lang == "zh" {
        "150 个汉字以内"
    } else {
        "under 60 words"
    };
    let prompt = format!(
        "Write 2-3 short sentences ({limit}): how today went against the user's rules and their last 30 days, \
         the one thing that mattered most, and one concrete point for tomorrow. If nothing was traded, say so in one sentence \
         and mention any open risk.\n\nData (JSON):\n{context}"
    );
    let a = ctx
        .llm()
        .chat(LlmChat::single(system, prompt), &NoLlmTools)
        .await?;
    Ok((!a.text.trim().is_empty()).then(|| clip(&a.text, 400)))
}

#[cfg(test)]
mod tests {
    sealpilot_kernel::assert_manifest!("plugin.toml");
}
