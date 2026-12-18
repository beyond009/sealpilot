//! Chat with a language model over one of three wire protocols, with read-only tools the caller provides.
//!
//! - OpenAI Chat Completions: OpenAI, DeepSeek, Qwen (DashScope), Kimi, GLM, SiliconFlow, OpenRouter,
//!   Ollama, LM Studio, vLLM and most gateways.
//! - Anthropic Messages: Claude, and the Anthropic-compatible endpoints some other vendors offer.
//! - Google Gemini `generateContent`.
//!
//! Within one request the conversation is kept in the provider's own message format, so provider-specific
//! parts (reasoning text, thinking blocks, thought signatures) go back exactly as they came.

mod anthropic;
mod gemini;
mod openai;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    OpenAi,
    Anthropic,
    Gemini,
}

/// Where and how to reach the model. `api_key` may be empty for local servers such as Ollama.
#[derive(Clone)]
pub struct Config {
    pub protocol: Protocol,
    /// e.g. `https://api.openai.com/v1`, `https://api.anthropic.com`, `https://generativelanguage.googleapis.com/v1beta`.
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// Output cap. Required by the Anthropic protocol (a default is used when 0); sent to the others only when set.
    pub max_tokens: u32,
    pub timeout: Duration,
}

impl std::fmt::Debug for Config {
    // The key is never printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("protocol", &self.protocol)
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field(
                "api_key",
                &if self.api_key.is_empty() {
                    "unset"
                } else {
                    "set"
                },
            )
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct Tool {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments. Keep it to the subset all three protocols accept:
    /// object / string / number / integer / boolean / array, `enum`, `description`, `required`.
    pub schema: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub args: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

/// One earlier turn of a chat, as plain text.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Turn {
    pub role: Role,
    pub content: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, o: Self) {
        self.input += o.input;
        self.output += o.output;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Done,
    Tools,
    /// The output cap was reached.
    Length,
    /// The provider declined (refusal, safety filter).
    Refused,
}

/// One model response, already appended to the conversation.
#[derive(Debug)]
pub struct Step {
    pub text: String,
    pub calls: Vec<Call>,
    pub stop: Stop,
    pub usage: Usage,
}

#[derive(Debug, Clone, Serialize)]
pub struct Answer {
    pub text: String,
    /// Names of the tools the model used, in order.
    pub tools_used: Vec<String>,
    pub usage: Usage,
    /// Model requests made.
    pub requests: u32,
    /// Cut short by the output cap or the step limit.
    pub truncated: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum AiError {
    #[error("the model service answered {status}: {message}")]
    Http { status: u16, message: String },
    #[error("cannot reach the model service: {0}")]
    Network(String),
    #[error("unexpected answer from the model service: {0}")]
    Format(String),
    #[error("the model declined to answer")]
    Refused,
    #[error("{0}")]
    Stopped(String),
}

/// Runs the tools the model calls. An `Err` goes back to the model as a failed tool result.
#[async_trait::async_trait]
pub trait Tools: Send + Sync {
    async fn run(&self, call: &Call) -> Result<String, String>;
}

/// No tools.
pub struct NoTools;

#[async_trait::async_trait]
impl Tools for NoTools {
    async fn run(&self, call: &Call) -> Result<String, String> {
        Err(format!("unknown tool {}", call.name))
    }
}

/// Called before every model request; returning `Err` stops the run (e.g. a daily request limit).
pub type Gate<'a> = &'a (dyn Fn() -> Result<(), String> + Send + Sync);

/// Called after every model request with its usage (for accounting).
pub type Meter<'a> = &'a (dyn Fn(Usage) + Send + Sync);

/// A conversation in one provider's own message format.
pub(crate) enum Conv {
    OpenAi(openai::Conv),
    Anthropic(anthropic::Conv),
    Gemini(gemini::Conv),
}

impl Conv {
    fn new(cfg: &Config, system: &str, history: &[Turn], tools: &[Tool]) -> Self {
        match cfg.protocol {
            Protocol::OpenAi => Conv::OpenAi(openai::Conv::new(system, history, tools)),
            Protocol::Anthropic => Conv::Anthropic(anthropic::Conv::new(system, history, tools)),
            Protocol::Gemini => Conv::Gemini(gemini::Conv::new(system, history, tools)),
        }
    }

    async fn step(&mut self, http: &reqwest::Client, cfg: &Config) -> Result<Step, AiError> {
        match self {
            Conv::OpenAi(c) => c.step(http, cfg).await,
            Conv::Anthropic(c) => c.step(http, cfg).await,
            Conv::Gemini(c) => c.step(http, cfg).await,
        }
    }

    fn results(&mut self, results: Vec<(Call, Result<String, String>)>) {
        match self {
            Conv::OpenAi(c) => c.results(results),
            Conv::Anthropic(c) => c.results(results),
            Conv::Gemini(c) => c.results(results),
        }
    }
}

/// Ask once, with earlier turns and tools; runs tool calls until the model answers or `max_steps` requests were made.
#[allow(clippy::too_many_arguments)]
pub async fn ask(
    http: &reqwest::Client,
    cfg: &Config,
    system: &str,
    history: &[Turn],
    tools: &[Tool],
    runner: &dyn Tools,
    max_steps: u32,
    gate: Gate<'_>,
    meter: Meter<'_>,
) -> Result<Answer, AiError> {
    let mut conv = Conv::new(cfg, system, history, tools);
    let mut ans = Answer {
        text: String::new(),
        tools_used: Vec::new(),
        usage: Usage::default(),
        requests: 0,
        truncated: false,
    };
    loop {
        gate().map_err(AiError::Stopped)?;
        let step = conv.step(http, cfg).await?;
        ans.requests += 1;
        ans.usage += step.usage;
        meter(step.usage);
        if !step.text.trim().is_empty() {
            if !ans.text.is_empty() {
                ans.text.push_str("\n\n");
            }
            ans.text.push_str(step.text.trim());
        }
        match step.stop {
            Stop::Refused if ans.text.is_empty() => return Err(AiError::Refused),
            Stop::Refused | Stop::Done => return Ok(ans),
            Stop::Length => {
                ans.truncated = true;
                return Ok(ans);
            }
            Stop::Tools if step.calls.is_empty() => return Ok(ans),
            Stop::Tools => {}
        }
        if ans.requests >= max_steps {
            ans.truncated = true;
            return Ok(ans);
        }
        let mut results = Vec::with_capacity(step.calls.len());
        for call in step.calls {
            ans.tools_used.push(call.name.clone());
            let r = runner.run(&call).await;
            results.push((call, r));
        }
        conv.results(results);
    }
}

/// One question, no tools: the answer's text.
pub async fn complete(
    http: &reqwest::Client,
    cfg: &Config,
    system: &str,
    prompt: &str,
    gate: Gate<'_>,
    meter: Meter<'_>,
) -> Result<Answer, AiError> {
    let turn = Turn {
        role: Role::User,
        content: prompt.to_string(),
    };
    ask(http, cfg, system, &[turn], &[], &NoTools, 1, gate, meter).await
}

/// Model ids the service offers (`GET /models`, `/v1/models` or Gemini's `/models`), sorted.
pub async fn list_models(http: &reqwest::Client, cfg: &Config) -> Result<Vec<String>, AiError> {
    let (url, headers): (String, Vec<(&str, String)>) = match cfg.protocol {
        Protocol::OpenAi => (
            join(&cfg.base_url, "/models"),
            if cfg.api_key.is_empty() {
                vec![]
            } else {
                vec![("authorization", format!("Bearer {}", cfg.api_key))]
            },
        ),
        Protocol::Anthropic => (
            join(&cfg.base_url, "/v1/models?limit=1000"),
            vec![
                ("anthropic-version", "2023-06-01".into()),
                ("x-api-key", cfg.api_key.clone()),
            ],
        ),
        Protocol::Gemini => (
            join(&cfg.base_url, "/models?pageSize=1000"),
            vec![("x-goog-api-key", cfg.api_key.clone())],
        ),
    };
    let mut req = http.get(&url).timeout(cfg.timeout);
    for (k, v) in &headers {
        req = req.header(*k, v);
    }
    let v = read(req).await?;
    let list = v
        .get("data")
        .or_else(|| v.get("models"))
        .and_then(Value::as_array)
        .ok_or_else(|| AiError::Format("no model list".into()))?;
    let mut ids: Vec<String> = list
        .iter()
        .filter(|m| {
            // Gemini lists embedding models too; keep the ones that can chat.
            m.get("supportedGenerationMethods")
                .and_then(Value::as_array)
                .is_none_or(|a| a.iter().any(|x| x == "generateContent"))
        })
        .filter_map(|m| {
            m.get("id")
                .or_else(|| m.get("name"))
                .and_then(Value::as_str)
        })
        .map(|s| s.trim_start_matches("models/").to_string())
        .collect();
    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// POST JSON and read JSON back; errors carry the service's own message, never the request headers.
pub(crate) async fn post(
    http: &reqwest::Client,
    cfg: &Config,
    url: &str,
    headers: &[(&str, String)],
    body: &Value,
) -> Result<Value, AiError> {
    let mut req = http.post(url).timeout(cfg.timeout).json(body);
    for (k, v) in headers {
        req = req.header(*k, v);
    }
    read(req).await
}

async fn read(req: reqwest::RequestBuilder) -> Result<Value, AiError> {
    let res = req.send().await.map_err(|e| {
        AiError::Network(if e.is_timeout() {
            "timed out".into()
        } else if e.is_connect() {
            "connection failed".into()
        } else {
            // reqwest errors may include the URL; the URL never holds the key (keys go in headers).
            e.to_string()
        })
    })?;
    let status = res.status();
    let text = res
        .text()
        .await
        .map_err(|e| AiError::Network(e.to_string()))?;
    if !status.is_success() {
        return Err(AiError::Http {
            status: status.as_u16(),
            message: error_message(&text),
        });
    }
    serde_json::from_str(&text).map_err(|_| AiError::Format(snippet(&text)))
}

fn error_message(body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let m = v
        .pointer("/error/message")
        .or_else(|| v.pointer("/message"))
        .or_else(|| v.pointer("/error"))
        .and_then(Value::as_str);
    match m {
        Some(m) => snippet(m),
        None if body.trim().is_empty() => "no details".into(),
        None => snippet(body),
    }
}

fn snippet(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() > 300 {
        format!("{}…", s.chars().take(300).collect::<String>())
    } else {
        s.to_string()
    }
}

/// `base` without a trailing slash, then `path`.
pub(crate) fn join(base: &str, path: &str) -> String {
    format!("{}{}", base.trim().trim_end_matches('/'), path)
}

/// Text of a tool result as sent back to the model.
pub(crate) fn result_text(r: &Result<String, String>) -> (String, bool) {
    match r {
        Ok(s) => (s.clone(), false),
        Err(e) => (format!("error: {e}"), true),
    }
}

#[cfg(test)]
mod tests;
