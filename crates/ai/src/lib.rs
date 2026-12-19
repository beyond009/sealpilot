//! Chat with a language model over one of three wire protocols, with read-only tools the caller provides.
//!
//! - OpenAI Chat Completions: OpenAI, DeepSeek, Qwen (DashScope), Kimi, GLM, SiliconFlow, OpenRouter, Grok
//!   and most gateways.
//! - Anthropic Messages: Claude, and the Anthropic-compatible endpoints some other vendors offer.
//! - Google Gemini `generateContent`.
//!
//! Within one request the conversation is kept in the provider's own message format, so provider-specific
//! parts (reasoning text, thinking blocks, thought signatures) go back exactly as they came.

mod anthropic;
mod gemini;
mod openai;
mod stream;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    OpenAi,
    Anthropic,
    Gemini,
}

/// Where and how to reach the model. The key is not part of it: the [`Http`] transport attaches it.
#[derive(Clone, Debug)]
pub struct Config {
    pub protocol: Protocol,
    /// e.g. `https://api.openai.com/v1`, `https://api.anthropic.com`, `https://generativelanguage.googleapis.com/v1beta`.
    pub base_url: String,
    pub model: String,
    /// Output cap. Required by the Anthropic protocol (a default is used when 0); sent to the others only when set.
    pub max_tokens: u32,
    pub timeout: Duration,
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

/// Where the transport puts the API key, if one is set (with no key, nothing is added).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAt {
    /// `Authorization: Bearer <key>`.
    Bearer,
    /// The key as the value of this header.
    Header(&'static str),
}

/// One HTTP request to the model service, without the key.
#[derive(Debug)]
pub struct Req<'a> {
    /// GET when true, else POST with a JSON body.
    pub get: bool,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Option<&'a Value>,
    pub key: KeyAt,
    pub timeout: Duration,
}

/// A response body arriving in pieces.
pub type ByteStream = Pin<Box<dyn futures_util::Stream<Item = Result<Vec<u8>, AiError>> + Send>>;

/// Sends requests to the model service and attaches the key. The answer is the status and the body text.
/// Errors are [`AiError::Network`].
#[async_trait::async_trait]
pub trait Http: Send + Sync {
    async fn send(&self, req: Req<'_>) -> Result<(u16, String), AiError>;
    /// The same request, with the body handed over as it arrives (a streamed answer). Dropping the stream
    /// closes the request. By default the whole body comes as one piece.
    async fn send_stream(&self, req: Req<'_>) -> Result<(u16, ByteStream), AiError> {
        let (status, text) = self.send(req).await?;
        let once = futures_util::stream::once(async move { Ok(text.into_bytes()) });
        Ok((status, Box::pin(once)))
    }
}

/// Sends with reqwest, holding the key itself (tests, and callers that own the key).
pub struct Direct {
    pub client: reqwest::Client,
    pub api_key: String,
}

impl Direct {
    async fn open(&self, req: Req<'_>) -> Result<reqwest::Response, AiError> {
        let mut rb = if req.get {
            self.client.get(&req.url)
        } else {
            self.client.post(&req.url)
        }
        .timeout(req.timeout);
        if let Some(b) = req.body {
            rb = rb.json(b);
        }
        for (k, v) in &req.headers {
            rb = rb.header(*k, v);
        }
        if !self.api_key.is_empty() {
            rb = match req.key {
                KeyAt::Bearer => rb.bearer_auth(&self.api_key),
                KeyAt::Header(h) => rb.header(h, &self.api_key),
            };
        }
        rb.send().await.map_err(|e| {
            AiError::Network(if e.is_timeout() {
                "timed out".into()
            } else if e.is_connect() {
                "connection failed".into()
            } else {
                // Without the URL; the key is never in it (keys go in headers), but stay safe.
                e.without_url().to_string()
            })
        })
    }
}

#[async_trait::async_trait]
impl Http for Direct {
    async fn send(&self, req: Req<'_>) -> Result<(u16, String), AiError> {
        let res = self.open(req).await?;
        let status = res.status().as_u16();
        let text = res
            .text()
            .await
            .map_err(|e| AiError::Network(e.without_url().to_string()))?;
        Ok((status, text))
    }

    async fn send_stream(&self, req: Req<'_>) -> Result<(u16, ByteStream), AiError> {
        let res = self.open(req).await?;
        let status = res.status().as_u16();
        let chunks = futures_util::stream::unfold(res, |mut res| async move {
            match res.chunk().await {
                Ok(Some(b)) => Some((Ok(b.to_vec()), res)),
                Ok(None) => None,
                Err(e) => Some((Err(AiError::Network(e.without_url().to_string())), res)),
            }
        });
        Ok((status, Box::pin(chunks)))
    }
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

/// Where a streamed answer goes while it arrives.
#[async_trait::async_trait]
pub trait Live: Send + Sync {
    /// More of the answer's visible text (reasoning and thinking are not included).
    fn text(&self, delta: &str);
    /// Resolves when the run should stop (the reader left): the open request is dropped, which closes it.
    async fn cancelled(&self) {
        std::future::pending::<()>().await
    }
}

/// The text of one step as the answer will hold it: leading white space dropped, trailing white space held
/// back until more text follows, and two newlines before a step that follows another one with text. So the
/// pieces handed out always add up to a prefix of [`Answer::text`].
struct StepText<'a> {
    live: &'a dyn Live,
    after_text: bool,
    state: Mutex<(bool, String)>,
}

#[async_trait::async_trait]
impl Live for StepText<'_> {
    fn text(&self, delta: &str) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let (started, pending) = &mut *st;
        let delta = if *started { delta } else { delta.trim_start() };
        if delta.is_empty() {
            return;
        }
        if !*started {
            *started = true;
            if self.after_text {
                self.live.text("\n\n");
            }
        }
        pending.push_str(delta);
        let body = pending.trim_end().len();
        if body > 0 {
            self.live.text(&pending[..body]);
            pending.drain(..body);
        }
    }
    async fn cancelled(&self) {
        self.live.cancelled().await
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

    async fn step(
        &mut self,
        http: &dyn Http,
        cfg: &Config,
        live: Option<&dyn Live>,
    ) -> Result<Step, AiError> {
        match self {
            Conv::OpenAi(c) => c.step(http, cfg, live).await,
            Conv::Anthropic(c) => c.step(http, cfg, live).await,
            Conv::Gemini(c) => c.step(http, cfg, live).await,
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
    http: &dyn Http,
    cfg: &Config,
    system: &str,
    history: &[Turn],
    tools: &[Tool],
    runner: &dyn Tools,
    max_steps: u32,
    gate: Gate<'_>,
    meter: Meter<'_>,
) -> Result<Answer, AiError> {
    run(
        http, cfg, system, history, tools, runner, max_steps, gate, meter, None,
    )
    .await
}

/// [`ask`], with the answer's text streamed to `live` as the model writes it. The pieces add up to the
/// answer's `text`; the request stops when `live` is cancelled.
#[allow(clippy::too_many_arguments)]
pub async fn ask_stream(
    http: &dyn Http,
    cfg: &Config,
    system: &str,
    history: &[Turn],
    tools: &[Tool],
    runner: &dyn Tools,
    max_steps: u32,
    gate: Gate<'_>,
    meter: Meter<'_>,
    live: &dyn Live,
) -> Result<Answer, AiError> {
    run(
        http,
        cfg,
        system,
        history,
        tools,
        runner,
        max_steps,
        gate,
        meter,
        Some(live),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run(
    http: &dyn Http,
    cfg: &Config,
    system: &str,
    history: &[Turn],
    tools: &[Tool],
    runner: &dyn Tools,
    max_steps: u32,
    gate: Gate<'_>,
    meter: Meter<'_>,
    live: Option<&dyn Live>,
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
        let sink = live.map(|live| StepText {
            live,
            after_text: !ans.text.is_empty(),
            state: Mutex::new((false, String::new())),
        });
        let step = conv
            .step(http, cfg, sink.as_ref().map(|s| s as &dyn Live))
            .await?;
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
    http: &dyn Http,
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
pub async fn list_models(http: &dyn Http, cfg: &Config) -> Result<Vec<String>, AiError> {
    let (url, headers, key): (String, Vec<(&'static str, String)>, KeyAt) = match cfg.protocol {
        Protocol::OpenAi => (join(&cfg.base_url, "/models"), vec![], KeyAt::Bearer),
        Protocol::Anthropic => (
            join(&cfg.base_url, "/v1/models?limit=1000"),
            vec![("anthropic-version", "2023-06-01".into())],
            KeyAt::Header("x-api-key"),
        ),
        Protocol::Gemini => (
            join(&cfg.base_url, "/models?pageSize=1000"),
            vec![],
            KeyAt::Header("x-goog-api-key"),
        ),
    };
    let req = Req {
        get: true,
        url,
        headers,
        body: None,
        key,
        timeout: cfg.timeout,
    };
    let v = read(http.send(req).await?)?;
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
    http: &dyn Http,
    cfg: &Config,
    url: &str,
    headers: Vec<(&'static str, String)>,
    key: KeyAt,
    body: &Value,
) -> Result<Value, AiError> {
    read(
        http.send(Req {
            get: false,
            url: url.to_string(),
            headers,
            body: Some(body),
            key,
            timeout: cfg.timeout,
        })
        .await?,
    )
}

fn read((status, text): (u16, String)) -> Result<Value, AiError> {
    if !(200..300).contains(&status) {
        return Err(AiError::Http {
            status,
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

#[cfg(test)]
mod stream_tests;
