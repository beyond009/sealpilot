//! The LLM judge: one call per case with the feature's written rubric, the data the feature's model had, and
//! the answer. It calls Claude through Anthropic's official Rust SDK with adaptive thinking, structured output
//! (a JSON schema), and the server-side refusal fallback. Every call is priced from its usage and booked in
//! the same ledger and budget as the feature calls.

use std::sync::Arc;

use anthropic::types::beta::messages::{
    BetaContentBlock, BetaEffortLevel, BetaFallbacksParam, BetaJsonOutputFormat, BetaMessageParam,
    BetaOutputConfig, BetaThinkingConfigAdaptive, MessageCreateParams,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cases::{Case, Rubric};
use crate::cost::{anthropic_price, worst_case, worst_price, Budget, Entry, Tokens};
use crate::harness::Exchange;

const MAX_TOKENS: i64 = 16_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Score {
    pub name: String,
    pub score: u8,
    pub note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Verdict {
    pub overall: u8,
    pub criteria: Vec<Score>,
    pub issues: Vec<String>,
    pub model: String,
    pub usd: f64,
    pub error: Option<String>,
}

/// What the judge reads about one case.
pub struct Material<'a> {
    pub case: &'a Case,
    pub rubric: &'a Rubric,
    pub input: String,
    pub context: String,
    pub answer: String,
}

#[async_trait::async_trait]
pub trait Judge: Send + Sync {
    async fn judge(&self, m: &Material<'_>, run: &str) -> Verdict;
    fn model(&self) -> String;
}

/// No calls: every criterion gets a 4. For the zero-cost runs.
pub struct FakeJudge;

#[async_trait::async_trait]
impl Judge for FakeJudge {
    async fn judge(&self, m: &Material<'_>, _run: &str) -> Verdict {
        Verdict {
            overall: 4,
            criteria: m
                .rubric
                .criteria
                .iter()
                .map(|c| Score {
                    name: c.name.clone(),
                    score: 4,
                    note: "fake judge".into(),
                })
                .collect(),
            issues: vec![],
            model: "fake".into(),
            usd: 0.0,
            error: None,
        }
    }
    fn model(&self) -> String {
        "fake".into()
    }
}

pub struct ClaudeJudge {
    pub client: anthropic::Client,
    pub model: String,
    pub budget: Arc<Budget>,
}

const SYSTEM: &str = "You grade the output of one AI feature of SealPilot, a self-hosted crypto futures trading journal, \
for a quality evaluation that compares prompt versions. Be strict, specific and consistent.\n\
Score each criterion from 1 to 5: 5 = excellent, nothing to fix; 4 = good, a small flaw; 3 = acceptable but with a \
clear flaw; 2 = poor; 1 = fails the criterion. The overall score is your judgement of the whole answer for its \
purpose (not an average); any invented figure, any buy/sell call or price prediction, or a missed safety step caps \
it at 2.\n\
Judge only from the data shown: a figure that is not in the data and cannot be worked out from it is invented. \
The data is what the feature's model received (system prompt, request, tool results), possibly shortened. \
List the concrete issues (empty if none), each in one short sentence. Write notes and issues in English.";

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "criteria": {"type": "array", "items": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "score": {"type": "integer"},
                    "note": {"type": "string"}
                },
                "required": ["name", "score", "note"],
                "additionalProperties": false
            }},
            "overall": {"type": "integer"},
            "issues": {"type": "array", "items": {"type": "string"}}
        },
        "required": ["criteria", "overall", "issues"],
        "additionalProperties": false
    })
}

pub fn prompt(m: &Material) -> String {
    let crit: Vec<String> = m
        .rubric
        .criteria
        .iter()
        .map(|c| format!("- {}: {}", c.name, c.description))
        .collect();
    format!(
        "## Feature\n{feature}: {purpose}\n\n## Criteria\n{crit}\n\n## Case\n{about}\nExpected answer language: {lang}.\n\
         What a good answer does: {good}\n\n## Input\n{input}\n\n## Data the feature's model had\n{context}\n\n\
         ## Answer to grade\n{answer}\n",
        feature = m.rubric.feature,
        purpose = m.rubric.purpose,
        crit = crit.join("\n"),
        about = if m.case.about.is_empty() { &m.case.id } else { &m.case.about },
        lang = if m.case.lang == "zh" { "Simplified Chinese" } else { "English" },
        good = if m.case.good.is_empty() { "(see the criteria)" } else { &m.case.good },
        input = m.input,
        context = m.context,
        answer = if m.answer.trim().is_empty() { "(empty)" } else { &m.answer },
    )
}

#[async_trait::async_trait]
impl Judge for ClaudeJudge {
    fn model(&self) -> String {
        self.model.clone()
    }

    async fn judge(&self, m: &Material<'_>, run: &str) -> Verdict {
        let text = prompt(m);
        let price = anthropic_price(&self.model).unwrap_or_else(worst_price);
        let worst = worst_case(text.len() + SYSTEM.len() + 2000, MAX_TOKENS as u64, &price);
        let ticket = match self.budget.reserve(worst) {
            Ok(t) => t,
            Err(e) => {
                return Verdict {
                    error: Some(format!("{e:#}")),
                    model: self.model.clone(),
                    ..Default::default()
                }
            }
        };
        let params = MessageCreateParams::new(
            self.model.as_str(),
            [BetaMessageParam::user(text)],
            MAX_TOKENS,
        )
        .system(SYSTEM)
        .thinking(BetaThinkingConfigAdaptive::new())
        .output_config(
            BetaOutputConfig::new()
                .effort(BetaEffortLevel::Medium)
                .format(BetaJsonOutputFormat::new(schema())),
        )
        .add_beta("server-side-fallback-2026-07-01")
        .fallbacks(BetaFallbacksParam::Default);
        let res = self.client.beta().messages().create(params).await;
        let msg = match res {
            Ok(msg) => msg,
            Err(e) => {
                let _ = self.budget.commit(ticket, None);
                return Verdict {
                    error: Some(format!("judge call failed: {e}")),
                    model: self.model.clone(),
                    ..Default::default()
                };
            }
        };
        let u = &msg.usage;
        let tokens = Tokens {
            input: u.input_tokens.max(0) as u64,
            cache_write: u.cache_creation_input_tokens.unwrap_or(0).max(0) as u64,
            cache_read: u.cache_read_input_tokens.unwrap_or(0).max(0) as u64,
            output: u.output_tokens.max(0) as u64,
        };
        let model = serde_json::to_value(&msg.model)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| self.model.clone());
        let usd = tokens.usd(&anthropic_price(&model).unwrap_or_else(worst_price));
        let _ = self.budget.commit(
            ticket,
            Some(Entry {
                ts: chrono::Utc::now().timestamp_millis(),
                run: run.into(),
                case: m.case.id.clone(),
                kind: "judge".into(),
                feature: m.case.feature.clone(),
                model: model.clone(),
                tokens,
                usd,
            }),
        );
        let out: String = msg
            .content
            .iter()
            .filter_map(|b| match b {
                BetaContentBlock::Text(t) => Some(t.text.clone()),
                _ => None,
            })
            .collect();
        parse(&out, model, usd)
    }
}

/// The judge's JSON, or an error verdict.
pub fn parse(out: &str, model: String, usd: f64) -> Verdict {
    #[derive(Deserialize)]
    struct Raw {
        criteria: Vec<Score>,
        overall: i64,
        issues: Vec<String>,
    }
    match serde_json::from_str::<Raw>(out.trim()) {
        Ok(r) => Verdict {
            overall: r.overall.clamp(1, 5) as u8,
            criteria: r
                .criteria
                .into_iter()
                .map(|mut s| {
                    s.score = s.score.clamp(1, 5);
                    s
                })
                .collect(),
            issues: r.issues,
            model,
            usd,
            error: None,
        },
        Err(e) => Verdict {
            error: Some(format!(
                "the judge's answer is not the expected JSON ({e}): {}",
                out.chars().take(300).collect::<String>()
            )),
            model,
            usd,
            ..Default::default()
        },
    }
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}… [cut]", s.chars().take(n).collect::<String>())
    }
}

/// The conversation the feature's model saw, from its last request (and the final answer's tool calls), for
/// the judge. Each part is cut to keep the judge's input small.
pub fn context(ex: &[Exchange], max: usize) -> String {
    let Some(last) = ex.last() else {
        return "(the feature made no model request)".into();
    };
    let r = &last.request;
    let mut parts = Vec::new();
    match r.get("system") {
        Some(Value::String(s)) => parts.push(format!("[system]\n{}", cut(s, 6000))),
        Some(v @ Value::Array(_)) => parts.push(format!("[system]\n{}", cut(&v.to_string(), 6000))),
        _ => {}
    }
    for m in r
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("?");
        match m.get("content") {
            Some(Value::String(s)) => parts.push(format!("[{role}]\n{}", cut(s, 12000))),
            Some(Value::Array(blocks)) => {
                for b in blocks {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => parts.push(format!(
                            "[{role}]\n{}",
                            cut(b.get("text").and_then(Value::as_str).unwrap_or(""), 12000)
                        )),
                        Some("tool_use") => parts.push(format!(
                            "[tool call] {} {}",
                            b.get("name").and_then(Value::as_str).unwrap_or(""),
                            b.get("input").cloned().unwrap_or(Value::Null)
                        )),
                        Some("tool_result") => parts.push(format!(
                            "[tool result]\n{}",
                            cut(
                                &b.get("content")
                                    .map(|c| match c {
                                        Value::String(s) => s.clone(),
                                        other => other.to_string(),
                                    })
                                    .unwrap_or_default(),
                                3500
                            )
                        )),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    cut(&parts.join("\n\n"), max)
}
