//! The five AI features: ask about your history, trade review, daily report note, weekly review, alert advice.

use super::tools::{self, live_json, round, strip_labels, summary_json, Data, Runner};
use super::{ai_error, lang_line, ready, Feature, Run};
use crate::api::load_rules;
use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::header;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use sealpilot_ai::{Role, Turn};
use sealpilot_core::live::{day_start, Alert};
use sealpilot_core::query::{day_string, group, local_time};
use sealpilot_core::stats::summary;
use sealpilot_core::{RuleSettings, Trip};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::mpsc;

const DAY: i64 = 86_400_000;

fn off(e: String) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, e)
}

fn internal(e: anyhow::Error) -> ApiError {
    tracing::error!("ai: {e:#}");
    ApiError::internal()
}

fn lang_of(l: &str) -> &'static str {
    if l == "zh" {
        "zh"
    } else {
        "en"
    }
}

/// The user's rules, as the model needs them to judge trades.
pub(crate) fn rules_json(r: &RuleSettings) -> Value {
    let mut on: Vec<&str> = Vec::new();
    let e = &r.enabled;
    for (k, v) in [
        ("no_stop", e.no_stop),
        ("risk_cap", e.risk_cap),
        ("open_risk", e.open_risk),
        ("add_loser", e.add_loser),
        ("long_hold", e.long_hold),
        ("crowded", e.crowded),
        ("win_rush", e.win_rush),
        ("daily_limit", e.daily_limit),
        ("loss_cap", e.loss_cap),
        ("liquidation", e.liquidation),
        ("off_list", e.off_list),
    ] {
        if v {
            on.push(k);
        }
    }
    json!({
        "rules_on": on,
        "max_loss_per_trade_usd": r.max_loss_usd,
        "max_open_risk_multiple": r.max_open_risk_mult,
        "max_hold_hours": r.max_hold_hours,
        "cooldown_after_win_minutes": r.cooldown_after_win_min,
        "daily_loss_limit_usd": r.daily_loss_limit_usd,
        "max_positions_same_direction": r.max_same_direction,
        "stop_within_minutes": r.no_stop_grace_min,
        "watchlist": r.watchlist,
    })
}

pub(crate) const RULE_GLOSSARY: &str = "Rule names: no_stop = no stop order soon after opening; risk_cap = loss at the stop above the per-trade limit; \
open_risk = all stops together risk too much; add_loser = added to a losing position; long_hold = held longer than the limit; \
crowded = too many positions in one direction; win_rush = new trade too soon after a winning close; \
daily_limit = traded after the daily loss limit; loss_cap = closed loss above the per-trade limit; \
liquidation = liquidated or close to it; off_list = instrument not on the watchlist; \
custom = a rule the user wrote themselves, the alert text says what it checks; \
equity_floor = account equity fell to the floor the user set for this trial period: stop trading and review.";

/// What the model should know about the user's own notes and tags.
fn journal_line(data: &Data) -> String {
    let n = data.noted();
    if n == 0 {
        return "The user has not written notes or tags on any trade yet.".into();
    }
    let tags: Vec<String> = data
        .tag_counts()
        .into_iter()
        .take(30)
        .map(|(t, c)| format!("{t} ({c})"))
        .collect();
    format!(
        "The user wrote notes, tags or a to-plan mark on {n} trades. Their own tags: {}. \
         Use my_tag, plan and has_note to filter or group by them; quote their notes when it helps.",
        if tags.is_empty() { "none".into() } else { tags.join(", ") }
    )
}

/// Exchange and kind of each account, never its label.
pub(crate) async fn accounts_json(s: &AppState) -> Value {
    let rows: Vec<(i64, String, String, i64)> = sqlx::query_as(
        "SELECT id, exchange, account_kind, (SELECT COUNT(*) FROM trips t WHERE t.account_id = accounts.id) FROM accounts ORDER BY id",
    )
    .fetch_all(&s.db)
    .await
    .unwrap_or_default();
    json!(rows
        .into_iter()
        .map(|(id, ex, kind, n)| json!({"account_id": id, "exchange": ex, "kind": kind, "closed_trades": n}))
        .collect::<Vec<_>>())
}

pub(crate) fn tz_name(m: i32) -> String {
    let sign = if m < 0 { '-' } else { '+' };
    let a = m.abs();
    format!("UTC{sign}{}:{:02}", a / 60, a % 60)
}

/// The user's time zone for the model: "Asia/Shanghai (UTC+8:00)", or just the offset.
pub(crate) fn tz_label(rules: &RuleSettings, m: i32) -> String {
    match rules.tz_name.as_deref().map(str::trim) {
        Some(n) if !n.is_empty() => format!("{n} ({})", tz_name(m)),
        _ => tz_name(m),
    }
}

/// Cut text for push channels (some cut messages at 2000 characters).
fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    format!("{}…", s.chars().take(max - 1).collect::<String>())
}

// ---------- ask ----------

#[derive(Deserialize)]
pub struct AskBody {
    messages: Vec<Turn>,
    #[serde(default)]
    lang: String,
    /// "calm": the calm-down coach instead of the analyst.
    #[serde(default)]
    mode: String,
}

/// Everything a chat turn needs, checked before any model request.
struct Prepared {
    feature: Feature,
    set: super::AiSettings,
    cfg: sealpilot_ai::Config,
    system: String,
    data: Data,
}

async fn prepare(s: &AppState, b: &AskBody) -> Result<Prepared, ApiError> {
    let feature = if b.mode == "calm" {
        Feature::Mind
    } else {
        Feature::Ask
    };
    let (set, cfg) = ready(s, feature).await.map_err(off)?;
    if b.messages.is_empty() || b.messages.last().map(|m| m.role) != Some(Role::User) {
        return Err(off("the last message must be a question".into()));
    }
    if b.messages.len() > 40 || b.messages.iter().any(|m| m.content.chars().count() > 8000) {
        return Err(off("the conversation is too long: start a new one".into()));
    }
    let rules = load_rules(s).await?;
    let data = Data::load(s, rules.clone()).await.map_err(internal)?;
    let tz = data.tz;
    if feature == Feature::Mind {
        let mut checkins = super::mind::load(s, 1).await.map_err(internal)?;
        let health = super::health::load(s, 1).await.map_err(internal)?;
        let labels = tools::account_labels(s).await;
        for c in &mut checkins {
            let mut v = Value::String(std::mem::take(&mut c.note));
            strip_labels(&mut v, &labels);
            c.note = v.as_str().unwrap_or_default().to_string();
        }
        let system = format!(
            "{calm}\n\nTimes are local ({tz_name}). Now: {now}.\nToday so far: {today}\nThe user's rules: {rules}\n{glossary}\n\
             {journal}\nUse my_state for their check-ins, iPhone Health figures and how days in each state went. Plain short Markdown at most. {lang}",
            calm = super::mind::CALM_PROMPT,
            tz_name = tz_label(&rules, tz),
            now = local_time(now_ms(), tz),
            today = super::mind::today(&data, checkins.first(), health.first(), now_ms()),
            rules = rules_json(&rules),
            glossary = RULE_GLOSSARY,
            journal = journal_line(&data),
            lang = lang_line(lang_of(&b.lang)),
        );
        return Ok(Prepared {
            feature,
            set,
            cfg,
            system,
            data,
        });
    }
    let first = data.trips.iter().map(|(_, t)| t.closed_ms).min();
    let last = data.trips.iter().map(|(_, t)| t.closed_ms).max();
    let system = format!(
        "You are SealPilot's trading analyst. The user trades crypto perpetual futures and asks about their own history.\n\
         Use the tools to look up figures; never guess or invent numbers. If the data cannot answer, say so.\n\
         Results are in USD; \"net\" is after fees and funding. Times are local ({tz_name}). Now: {now}.\n\
         Closed trades on record: {n}, from {first} to {last}. Accounts (refer to them by id): {accounts}\n\
         {journal}\n\
         The user's rules: {rules}\n{glossary}\n\
         Answer the question directly first, with the key figures, then at most a few lines of explanation. \
         When useful, point out a pattern and one concrete thing to try. Use short Markdown (bold, lists); no tables wider than 4 columns. \
         Do not give price predictions or tell the user to buy or sell anything. \
         You can only read; you cannot change settings. If the user wants to set or change their rules, answer from the data, \
         then tell them the AI page's \"Tailor rules\" (定制规则) tab proposes rule values from their history for them to apply. {lang}",
        tz_name = tz_label(&rules, tz),
        now = local_time(now_ms(), tz),
        n = data.trips.len(),
        first = first.map(|t| local_time(t, tz)).unwrap_or_else(|| "-".into()),
        last = last.map(|t| local_time(t, tz)).unwrap_or_else(|| "-".into()),
        accounts = accounts_json(s).await,
        journal = journal_line(&data),
        rules = rules_json(&rules),
        glossary = RULE_GLOSSARY,
        lang = lang_line(lang_of(&b.lang)),
    );
    Ok(Prepared {
        feature,
        set,
        cfg,
        system,
        data,
    })
}

/// Passes tool calls through, telling the browser what is being looked up.
struct Progress<'a> {
    inner: &'a Runner<'a>,
    tx: Option<&'a mpsc::UnboundedSender<Value>>,
}

#[async_trait::async_trait]
impl sealpilot_ai::Tools for Progress<'_> {
    async fn run(&self, call: &sealpilot_ai::Call) -> Result<String, String> {
        if let Some(tx) = self.tx {
            let _ = tx.send(json!({"type": "tool", "name": call.name, "args": call.args}));
        }
        sealpilot_ai::Tools::run(self.inner, call).await
    }
}

async fn run_ask(
    s: &AppState,
    p: &Prepared,
    messages: &[Turn],
    tx: Option<&mpsc::UnboundedSender<Value>>,
) -> Result<sealpilot_ai::Answer, sealpilot_ai::AiError> {
    let run = Run::new(s, &p.set, p.feature).await;
    let runner = Runner { s, data: &p.data };
    let progress = Progress { inner: &runner, tx };
    let r = sealpilot_ai::ask(
        &s.push_http,
        &p.cfg,
        &p.system,
        messages,
        &tools::definitions(),
        &progress,
        10,
        // A closed page stops the run before the next model request.
        &|| {
            if tx.is_some_and(|t| t.is_closed()) {
                return Err("stopped".into());
            }
            run.gate()
        },
        &|u| run.meter(u),
    )
    .await;
    run.finish().await;
    r
}

pub async fn ask(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<AskBody>,
) -> Result<Json<Value>, ApiError> {
    let p = prepare(&s, &b).await?;
    let ans = run_ask(&s, &p, &b.messages, None).await.map_err(ai_error)?;
    Ok(Json(json!(ans)))
}

/// The same as `ask`, as newline-delimited JSON: `tool` events while it works, then `answer` or `error`.
pub async fn ask_stream(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<AskBody>,
) -> Result<Response, ApiError> {
    let p = prepare(&s, &b).await?;
    let (tx, rx) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        let last = match run_ask(&s, &p, &b.messages, Some(&tx)).await {
            Ok(a) => json!({"type": "answer", "answer": a}),
            Err(e) => json!({"type": "error", "error": e.to_string()}),
        };
        let _ = tx.send(last);
    });
    let lines = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|v| (Ok::<_, std::convert::Infallible>(format!("{v}\n")), rx))
    });
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-ndjson"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        Body::from_stream(lines),
    )
        .into_response())
}

// ---------- trade review ----------

#[derive(Deserialize)]
pub struct ReviewQuery {
    account: i64,
    key: String,
    #[serde(default)]
    lang: String,
}

fn review_ref(account: i64, key: &str) -> String {
    format!("{account}|{key}")
}

async fn saved(s: &AppState, kind: &str, r: &str, lang: &str) -> Option<Value> {
    let row: Option<(String, String, i64)> = sqlx::query_as(
        "SELECT text, model, created_at FROM ai_notes WHERE kind = ? AND ref = ? AND lang = ?",
    )
    .bind(kind)
    .bind(r)
    .bind(lang)
    .fetch_optional(&s.db)
    .await
    .ok()
    .flatten();
    row.map(|(text, model, at)| json!({"text": text, "model": model, "created_at": at}))
}

async fn save(s: &AppState, kind: &str, r: &str, lang: &str, text: &str, model: &str) {
    let _ = sqlx::query(
        "INSERT INTO ai_notes (kind, ref, lang, text, model, created_at) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (kind, ref, lang) DO UPDATE SET text = excluded.text, model = excluded.model, created_at = excluded.created_at",
    )
    .bind(kind)
    .bind(r)
    .bind(lang)
    .bind(text)
    .bind(model)
    .bind(now_ms())
    .execute(&s.db)
    .await;
}

/// A saved review (null if none). Reading never asks the model.
pub async fn review_get(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Query(q): Query<ReviewQuery>,
) -> Json<Value> {
    let lang = lang_of(&q.lang);
    Json(
        saved(&s, "trade", &review_ref(q.account, &q.key), lang)
            .await
            .unwrap_or(Value::Null),
    )
}

/// Write (or rewrite) the review of one trade.
pub async fn review_post(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(q): Json<ReviewQuery>,
) -> Result<Json<Value>, ApiError> {
    let (set, cfg) = ready(&s, Feature::TradeReview).await.map_err(off)?;
    let lang = lang_of(&q.lang);
    let rules = load_rules(&s).await?;
    let data = Data::load(&s, rules.clone()).await.map_err(internal)?;
    let tz = data.tz;
    let i = data
        .trips
        .iter()
        .position(|(a, t)| *a == q.account && t.key == q.key)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such trade"))?;
    let (acc, t) = &data.trips[i];
    let fills = tools::trade_fills(&s, *acc, t, tz)
        .await
        .map_err(internal)?;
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
            json!({"account_id": a, "inst": x.inst, "dir": sealpilot_core::history::dir_name(x.dir),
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
         Do not predict prices or tell the user to buy or sell. {RULE_GLOSSARY} {}",
        lang_line(lang)
    );
    let prompt = format!(
        "Review this trade. Sections (short Markdown headings): \
         **What happened** (2-3 sentences from the fills: entries, adds, exits, timing); \
         **Rules** (which of the user's rules it broke and what that cost, or that it kept them); \
         **Done well** and **To improve** (1-3 bullets each, concrete); \
         **Compared with your history** (one or two lines using the summaries). \
         Under 250 words.\n\nData (JSON):\n{context}"
    );
    let run = Run::new(&s, &set, Feature::TradeReview).await;
    let r = sealpilot_ai::complete(&s.push_http, &cfg, &system, &prompt, &|| run.gate(), &|u| {
        run.meter(u)
    })
    .await;
    run.finish().await;
    let ans = r.map_err(ai_error)?;
    let rf = review_ref(*acc, &t.key);
    save(&s, "trade", &rf, lang, &ans.text, &set.model).await;
    Ok(Json(
        saved(&s, "trade", &rf, lang).await.unwrap_or(Value::Null),
    ))
}

// ---------- daily report note ----------

/// A short AI note for the daily report, or None when the feature is off or the model fails.
pub async fn report_note(s: &AppState, rules: &RuleSettings, now: i64) -> Option<String> {
    let (set, cfg) = ready(s, Feature::DailyNote).await.ok()?;
    let data = Data::load(s, rules.clone()).await.ok()?;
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
    let alerts: Vec<(String, i64)> = sqlx::query_as(
        "SELECT rule, COUNT(*) FROM alerts WHERE ts >= ? AND rule != 'order' GROUP BY rule",
    )
    .bind(day)
    .fetch_all(&s.db)
    .await
    .unwrap_or_default();
    let lang = lang_of(&rules.alert_lang);
    let context = json!({
        "date": day_string(sealpilot_core::history::local_day(now, tz)),
        "closed_today": today,
        "alerts_today": alerts.into_iter().collect::<std::collections::BTreeMap<_, _>>(),
        "open_now": live_json(s, tz),
        "last_30_days": summary_json(&month),
        "rules": rules_json(rules),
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
    let run = Run::new(s, &set, Feature::DailyNote).await;
    let r = sealpilot_ai::complete(&s.push_http, &cfg, &system, &prompt, &|| run.gate(), &|u| {
        run.meter(u)
    })
    .await;
    run.finish().await;
    match r {
        Ok(a) if !a.text.trim().is_empty() => Some(clip(&a.text, 400)),
        Ok(_) => None,
        Err(e) => {
            tracing::warn!("ai daily note: {e}");
            None
        }
    }
}

// ---------- weekly review ----------

/// The review of the 7 local days before `now`'s day (or of the week so far when `now` is late in it).
async fn weekly_text(s: &AppState, now: i64) -> Result<(String, String), ApiError> {
    let (set, cfg) = ready(s, Feature::WeeklyReview).await.map_err(off)?;
    let rules = load_rules(s).await?;
    let data = Data::load(s, rules.clone()).await.map_err(internal)?;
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
    let alerts: Vec<(String, i64)> = sqlx::query_as(
        "SELECT rule, COUNT(*) FROM alerts WHERE ts >= ? AND ts < ? AND rule != 'order' GROUP BY rule",
    )
    .bind(start)
    .bind(end)
    .fetch_all(&s.db)
    .await?;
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
        "alerts": alerts.into_iter().collect::<std::collections::BTreeMap<_, _>>(),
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
    let run = Run::new(s, &set, Feature::WeeklyReview).await;
    let r = sealpilot_ai::complete(&s.push_http, &cfg, &system, &prompt, &|| run.gate(), &|u| {
        run.meter(u)
    })
    .await;
    run.finish().await;
    let ans = r.map_err(ai_error)?;
    let title = if lang == "zh" {
        format!("SealPilot 周复盘 {period}")
    } else {
        format!("SealPilot weekly review {period}")
    };
    let text = clip(&ans.text, 1800);
    save(s, "weekly", &period, lang, &text, &set.model).await;
    Ok((title, text))
}

#[derive(Deserialize)]
pub struct WeeklyBody {
    #[serde(default)]
    send: bool,
}

/// Write the weekly review now; with `send`, also deliver it to every channel.
pub async fn weekly(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<WeeklyBody>,
) -> Result<Json<Value>, ApiError> {
    let (title, text) = weekly_text(&s, now_ms()).await?;
    let delivered = if b.send {
        crate::monitor::deliver(&s, &title, &format!("{title}\n\n{text}")).await
    } else {
        0
    };
    Ok(Json(
        json!({"title": title, "text": text, "delivered": delivered}),
    ))
}

/// Send the weekly review once a week, on the chosen day at the daily report time.
pub async fn weekly_due(s: &Arc<AppState>) -> anyhow::Result<()> {
    let set = super::load(s).await;
    if !set.on(Feature::WeeklyReview) {
        return Ok(());
    }
    let rules = load_rules(s)
        .await
        .map_err(|_| anyhow::anyhow!("cannot read the rules"))?;
    let Some(at) = rules.report_minute() else {
        return Ok(());
    };
    let now = now_ms();
    let tz = rules.tz_offset_min;
    let day = day_start(now, tz);
    let weekday = (sealpilot_core::history::local_day(now, tz) + 3).rem_euclid(7) + 1;
    if weekday != set.weekly_day as i64 || (now - day) / 60_000 < at {
        return Ok(());
    }
    let last: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'last_weekly_day'")
            .fetch_optional(&s.db)
            .await?;
    if last.as_deref() == Some(day.to_string().as_str()) {
        return Ok(());
    }
    // Mark first: a failure is not retried every minute.
    sqlx::query("INSERT INTO settings (key, value) VALUES ('last_weekly_day', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(day.to_string())
        .execute(&s.db)
        .await?;
    // In the background: the model can take a while and the monitor keeps checking meanwhile.
    let s = s.clone();
    tokio::spawn(async move {
        match weekly_text(&s, now).await {
            Ok((title, text)) => {
                crate::monitor::deliver(&s, &title, &format!("{title}\n\n{text}")).await;
            }
            Err(e) => tracing::warn!("ai weekly review: {}", e.message),
        }
    });
    Ok(())
}

// ---------- alert advice ----------

/// After an alert went out: ask for one short piece of advice and send it as a follow-up.
/// Runs in the background, so alerts are never held up by the model.
pub fn alert_advice(
    s: Arc<AppState>,
    alert_id: i64,
    alert: Alert,
    text: String,
    rules: RuleSettings,
) {
    if alert.rule == "order" {
        return;
    }
    tokio::spawn(async move {
        if let Err(e) = advise(&s, alert_id, &alert, &text, &rules).await {
            tracing::debug!("ai alert advice: {e}");
        }
    });
}

async fn advise(
    s: &AppState,
    alert_id: i64,
    alert: &Alert,
    text: &str,
    rules: &RuleSettings,
) -> Result<(), String> {
    let (set, cfg) = ready(s, Feature::AlertAdvice).await?;
    let hour: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ai_usage WHERE feature = 'alert_advice' AND ts >= ?",
    )
    .bind(now_ms() - 3_600_000)
    .fetch_one(&s.db)
    .await
    .unwrap_or(0);
    if set.alert_hourly_limit == 0 || hour >= set.alert_hourly_limit as i64 {
        return Err("hourly advice limit reached".into());
    }
    // An alert that repeats while the condition lasts (e.g. equity at the floor) gets advice once per 6 hours.
    let recent: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM alerts WHERE key = ? AND advice IS NOT NULL AND ts >= ? AND id != ?",
    )
    .bind(&alert.key)
    .bind(now_ms() - 6 * 3_600_000)
    .bind(alert_id)
    .fetch_one(&s.db)
    .await
    .unwrap_or(0);
    if recent > 0 {
        return Err("advice already given for this alert recently".into());
    }
    let tz = rules.tz_offset_min;
    let mut detail = serde_json::to_value(&alert.message).unwrap_or(Value::Null);
    strip_labels(&mut detail, &tools::account_labels(s).await);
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
            let data = Data::load(s, rules.clone())
                .await
                .map_err(|e| e.to_string())?;
            let f = sealpilot_core::query::TradeFilter {
                inst: Some(sealpilot_core::trips::base_of(i)),
                from: Some(day_string(sealpilot_core::history::local_day(
                    now_ms() - 90 * DAY,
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
        "open_now": live_json(s, tz),
        "same_instrument_last_90_days": history,
        "rules": rules_json(rules),
    });
    let system = format!(
        "You are SealPilot's risk coach. The user's own trading rule was just broken and they got an alert. \
         Give one or two short sentences of practical, calm advice about risk and discipline for this exact situation \
         (for example: place the stop now at a level that keeps the loss within the limit, cut the added size, stop for the day). \
         Plain text, no Markdown. Never predict prices or tell the user which way to trade. {RULE_GLOSSARY} {}",
        lang_line(lang)
    );
    let limit = if lang == "zh" {
        "60 个汉字以内"
    } else {
        "under 30 words"
    };
    let prompt = format!("Advice ({limit}).\n\nData (JSON):\n{context}");
    let run = Run::new(s, &set, Feature::AlertAdvice).await;
    let r = sealpilot_ai::complete(&s.push_http, &cfg, &system, &prompt, &|| run.gate(), &|u| {
        run.meter(u)
    })
    .await;
    run.finish().await;
    let advice = clip(&r.map_err(|e| e.to_string())?.text, 200);
    if advice.is_empty() {
        return Ok(());
    }
    let _ = sqlx::query("UPDATE alerts SET advice = ? WHERE id = ?")
        .bind(&advice)
        .bind(alert_id)
        .execute(&s.db)
        .await;
    let first = text.lines().next().unwrap_or_default();
    crate::monitor::deliver(s, "SealPilot AI", &format!("{first}\n💡 {advice}")).await;
    Ok(())
}
