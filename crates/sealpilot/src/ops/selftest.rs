//! The pipeline self-test: one synthetic closed trade, marked `test`, through the real event path, with every
//! stage timed.
//!
//! 1. **event**: `trade.closed@1` with `test: true`, emitted on the kernel bus. The kernel never logs it and hands
//!    it only to the official rules engines (`TEST_HEARS`): not to `sync.history`, the trial, the benchmark, AI
//!    features or any third-party plugin.
//! 2. **engines**: their answers, `rule.broken@1` also marked `test`, read from the kernel's tap. `rules.core`
//!    judges the trade on a copy of its memory and drops it; it answers `self_test` when no close rule is on.
//! 3. **sink**: the answers rendered as the alert sink renders alerts (the owner's language, the account label put
//!    back), every line prefixed `[TEST]` / `[测试]`. Not stored in `alerts`, so today's report and counts are
//!    untouched.
//! 4. **notify**: delivered to every enabled channel through the `notify.*` plugins; the report names the ones
//!    that accepted it.
//! 5. **report**: the daily report's lines for the synthetic trade, as a preview (never sent).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sealpilot_core::live::render;
use sealpilot_core::report::{daily_report, ReportInput};
use sealpilot_kernel::events::{Dir, RuleBroken, SeenClose, TradeClosed, Trip};
use sealpilot_kernel::exchange::CloseResult;
use sealpilot_kernel::RuleEngine;
use serde::Serialize;

use crate::{now_ms, AppState};

/// The synthetic trade's account id: no real account has it.
pub const TEST_ACCOUNT: i64 = 0;
pub const TEST_INST: &str = "TEST-USDT-SWAP";
/// How long to wait for the engines' answers after the event's listeners return.
const ANSWER_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Trigger {
    Manual,
    Weekly,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stage {
    /// `event`, `engines`, `sink`, `notify`, `report`.
    pub id: &'static str,
    pub ok: bool,
    pub ms: u64,
    /// What happened, in English (the browser shows its own words per stage and this as a detail).
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChannelResult {
    /// The notify service (`notify.telegram:3`).
    pub name: String,
    /// `telegram`, `webpush`, …
    pub kind: String,
    /// The channel's or device's label.
    pub label: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    pub ok: bool,
    pub trigger: Trigger,
    pub started_ms: i64,
    pub total_ms: u64,
    pub lang: String,
    pub stages: Vec<Stage>,
    pub channels: Vec<ChannelResult>,
    /// The rules the engines said the trade broke.
    pub rules: Vec<String>,
    /// The `[TEST]` message as sent.
    pub message: String,
    /// The daily report's lines for the synthetic trade (a preview, not sent).
    pub report: String,
}

pub fn prefix(lang: &str) -> &'static str {
    if lang == "zh" {
        "[测试]"
    } else {
        "[TEST]"
    }
}

fn label(lang: &str) -> &'static str {
    if lang == "zh" {
        "测试账户"
    } else {
        "Test account"
    }
}

/// Every non-empty line prefixed, so no part of a test reads like a real alert.
pub fn prefixed(text: &str, lang: &str) -> String {
    let p = prefix(lang);
    text.lines()
        .map(|l| {
            if l.trim().is_empty() {
                String::new()
            } else {
                format!("{p} {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The synthetic closed trade: a long on `TEST-USDT-SWAP`, held 30 minutes, closed at a loss of 1.5 × the
/// owner's per-trade limit (so the loss-cap rule fires when it is on).
pub fn synthetic(now: i64, max_loss_usd: f64) -> TradeClosed {
    let opened = now - 30 * 60_000;
    let loss = (max_loss_usd.max(1.0) * 1.5).round();
    let key = format!("{TEST_ACCOUNT}|{TEST_INST}|long|{opened}");
    let (entry, qty) = (100.0, 10.0);
    let exit = entry - loss / qty;
    TradeClosed {
        account: TEST_ACCOUNT,
        key: key.clone(),
        trip: Trip {
            key,
            inst: TEST_INST.into(),
            base: "TEST".into(),
            dir: Dir::Long,
            opened_ms: opened,
            closed_ms: now,
            entry_px: entry,
            exit_px: exit,
            max_qty: qty,
            notional: entry * qty,
            gross: -loss,
            fee: 0.0,
            funding: 0.0,
            net: -loss,
            liquidated: false,
            carried: false,
            leverage: None,
        },
        history_key: None,
        reported: Some(CloseResult {
            pnl: -loss,
            liquidated: false,
        }),
        seen: Some(SeenClose {
            opened_ms: opened,
            closed_ms: now,
            max_notional: entry * qty,
            last_px: exit,
        }),
        test: true,
    }
}

fn self_test_text(lang: &str) -> String {
    if lang == "zh" {
        "规则引擎收到了测试交易；平仓相关规则（单笔亏损上限、强平）都已关闭，所以没有规则触发。"
            .into()
    } else {
        "The rules engine received the test trade; the close rules (loss cap, liquidation) are off, so no rule fired.".into()
    }
}

fn footer(lang: &str) -> &'static str {
    if lang == "zh" {
        "这是 SealPilot 提醒链路的自检消息，没有记录任何交易。"
    } else {
        "This is a SealPilot alert pipeline self-test. No trade was recorded."
    }
}

/// The engines' answers as one message, the way the alert sink renders alerts, every line prefixed.
pub fn message(answers: &[RuleBroken], lang: &str) -> String {
    let labels = BTreeMap::from([(TEST_ACCOUNT, label(lang).to_string())]);
    let mut lines: Vec<String> = answers
        .iter()
        .map(|b| {
            if b.rule_id == "self_test" {
                format!("ℹ️ {}", self_test_text(lang))
            } else {
                let a = crate::plug::rules_sink::alert_of(b, &labels);
                render(&a.message, lang)
            }
        })
        .collect();
    if lines.is_empty() {
        lines.push(if lang == "zh" {
            "没有规则引擎回应测试交易。".into()
        } else {
            "No rules engine answered the test trade.".into()
        });
    }
    lines.push(footer(lang).into());
    prefixed(&lines.join("\n"), lang)
}

/// The daily report's lines for the synthetic trade alone (with the rules it broke), prefixed.
pub fn report_preview(
    ev: &TradeClosed,
    rules: &[String],
    lang: &str,
    tz_offset_min: i32,
) -> String {
    let t = &ev.trip;
    let trip = sealpilot_core::Trip {
        key: t.key.clone(),
        inst: t.inst.clone(),
        base: t.base.clone(),
        dir: sealpilot_core::Dir::Long,
        opened_ms: t.opened_ms,
        closed_ms: t.closed_ms,
        entry_px: t.entry_px,
        exit_px: t.exit_px,
        max_qty: t.max_qty,
        notional: t.notional,
        gross: t.gross,
        fee: t.fee,
        funding: t.funding,
        net: t.net,
        liquidated: t.liquidated,
        carried: false,
        leverage: None,
        facts: None,
    };
    let local =
        chrono::DateTime::from_timestamp_millis(t.closed_ms + tz_offset_min as i64 * 60_000)
            .unwrap_or_default();
    let tags: Vec<&'static str> = rules
        .iter()
        .filter_map(|r| {
            sealpilot_core::settings::RULE_IDS
                .iter()
                .find(|id| **id == r.as_str())
                .copied()
        })
        .collect();
    let mut alerts = BTreeMap::new();
    for r in rules {
        *alerts.entry(r.clone()).or_insert(0) += 1;
    }
    let name = label(lang).to_string();
    let input = ReportInput {
        date: format!(
            "{} ({})",
            local.format("%Y-%m-%d"),
            sealpilot_core::settings::utc_label(tz_offset_min)
        ),
        day_pnl: vec![(name.clone(), Some(t.net))],
        daily_limit: f64::MAX,
        closed: vec![(name, &trip, tags)],
        alerts,
        open: Vec::new(),
        now_ms: t.closed_ms,
    };
    prefixed(&daily_report(&input, lang), lang)
}

fn ms_since(t: Instant) -> u64 {
    t.elapsed().as_millis() as u64
}

/// Channel names → kind and label, from the channel and browser-subscription rows.
async fn channel_labels(s: &AppState) -> BTreeMap<String, (String, String)> {
    let mut out = BTreeMap::new();
    let rows: Vec<(i64, String, String)> = sqlx::query_as("SELECT id, kind, label FROM channels")
        .fetch_all(&s.db)
        .await
        .unwrap_or_default();
    for (id, kind, label) in rows {
        out.insert(format!("notify.{kind}:{id}"), (kind, label));
    }
    let rows: Vec<(i64, String)> = sqlx::query_as("SELECT id, label FROM push_subscriptions")
        .fetch_all(&s.db)
        .await
        .unwrap_or_default();
    for (id, label) in rows {
        out.insert(
            format!("{}:{id}", crate::alert_sink::WEBPUSH),
            ("webpush".into(), label),
        );
    }
    out
}

fn kind_of(name: &str) -> String {
    name.strip_prefix("notify.")
        .unwrap_or(name)
        .split(':')
        .next()
        .unwrap_or("")
        .to_string()
}

/// Runs the self-test. `None` when one is already running.
pub async fn run(s: &Arc<AppState>, trigger: Trigger) -> Option<Report> {
    let _one = s.ops.running.try_lock().ok()?;
    let started_ms = now_ms();
    let all = Instant::now();
    let lang = super::alert_lang(s).await;
    let rules = crate::api::load_rules(s).await.unwrap_or_default();
    let mut stages = Vec::new();

    // 1. The event, on the bus.
    let ev = synthetic(started_ms, rules.max_loss_usd);
    let mut rx = s.kernel.subscribe();
    let t = Instant::now();
    let engines = s.kernel.services_of::<dyn RuleEngine>();
    let sent = s.kernel.parallel(ev.clone()).await;
    stages.push(Stage {
        id: "event",
        ok: sent.is_ok(),
        ms: ms_since(t),
        detail: match &sent {
            Ok(()) => "trade.closed@1 (test) emitted".into(),
            Err(e) => format!("not emitted: {e:#}"),
        },
    });

    // 2. The engines' answers, from the tap.
    let t = Instant::now();
    let mut answers: Vec<RuleBroken> = Vec::new();
    if sent.is_ok() {
        let deadline = tokio::time::Instant::now() + ANSWER_WAIT;
        loop {
            match rx.try_recv() {
                Ok(e) if e.test && e.event == "rule.broken" => {
                    if let Ok(b) = serde_json::from_value::<RuleBroken>(e.payload) {
                        if b.account == TEST_ACCOUNT {
                            answers.push(b);
                        }
                    }
                    continue;
                }
                Ok(_) => continue,
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => {}
            }
            // The listeners have returned; their answers are on the tap. Wait a moment only when none came.
            if !answers.is_empty() || tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    drop(rx);
    let fired: Vec<String> = answers
        .iter()
        .filter(|b| b.rule_id != "self_test")
        .map(|b| b.rule_id.clone())
        .collect();
    stages.push(Stage {
        id: "engines",
        ok: !answers.is_empty(),
        ms: ms_since(t),
        detail: if engines.is_empty() {
            "no rules engine is on".into()
        } else if answers.is_empty() {
            format!(
                "no answer from {}",
                engines
                    .iter()
                    .map(|(n, _)| n.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else if fired.is_empty() {
            "answered; no close rule is on".into()
        } else {
            format!("rules fired: {}", fired.join(", "))
        },
    });

    // 3. The alert sink's rendering.
    let t = Instant::now();
    let text = message(&answers, &lang);
    stages.push(Stage {
        id: "sink",
        ok: !answers.is_empty() && !text.is_empty(),
        ms: ms_since(t),
        detail: format!("{} line(s), not stored", text.lines().count()),
    });

    // 4. The channels.
    let t = Instant::now();
    let names = channel_labels(s).await;
    let title = format!("SealPilot {}", prefix(&lang));
    let report = crate::alert_sink::deliver_report(s, &title, &text).await;
    let mut channels = Vec::new();
    if let Some(r) = &report {
        for n in &r.delivered {
            let (kind, label) = names
                .get(n)
                .cloned()
                .unwrap_or_else(|| (kind_of(n), String::new()));
            channels.push(ChannelResult {
                name: n.clone(),
                kind,
                label,
                ok: true,
                error: None,
            });
        }
        for (n, why) in &r.failed {
            let (kind, label) = names
                .get(n)
                .cloned()
                .unwrap_or_else(|| (kind_of(n), String::new()));
            channels.push(ChannelResult {
                name: n.clone(),
                kind,
                label,
                ok: false,
                error: Some(why.clone()),
            });
        }
    }
    let accepted = channels.iter().filter(|c| c.ok).count();
    stages.push(Stage {
        id: "notify",
        ok: accepted > 0,
        ms: ms_since(t),
        detail: match &report {
            None => "no notification channel is on".into(),
            Some(_) => format!("{accepted} of {} accepted", channels.len()),
        },
    });

    // 5. The daily report's lines, previewed.
    let t = Instant::now();
    let preview = report_preview(&ev, &fired, &lang, rules.tz_offset_min);
    stages.push(Stage {
        id: "report",
        ok: !preview.is_empty(),
        ms: ms_since(t),
        detail: "preview only, not sent".into(),
    });

    let r = Report {
        ok: stages.iter().all(|st| st.ok),
        trigger,
        started_ms,
        total_ms: ms_since(all),
        lang,
        stages,
        channels,
        rules: fired,
        message: text,
        report: preview,
    };
    s.ops.set_last_selftest(r.clone());
    Some(r)
}
