//! An [`LlmProvider`] for one wire protocol of `sealpilot-ai`, sending through the kernel's [`LlmHttp`]: the
//! provider never holds the key and cannot reach any other address than the connection's.

use std::time::Duration;

use async_trait::async_trait;
use sealpilot_ai::{
    AiError, ByteStream, Config, Http, KeyAt, Live, Protocol, Req, Role, Tool, Turn,
};
use sealpilot_kernel::{
    LlmAnswer, LlmChat, LlmConnection, LlmFailure, LlmHttp, LlmHttpRequest, LlmKeyAt, LlmMeter,
    LlmProvider, LlmTools, LlmUsage,
};

pub struct ProtocolProvider(pub Protocol);

impl ProtocolProvider {
    pub fn name(&self) -> &'static str {
        match self.0 {
            Protocol::OpenAi => "openai",
            Protocol::Anthropic => "anthropic",
            Protocol::Gemini => "gemini",
        }
    }
}

struct Via<'a>(&'a dyn LlmHttp);

fn net(e: anyhow::Error) -> AiError {
    match LlmFailure::of(&e) {
        Some(LlmFailure::Network(m)) => AiError::Network(m.clone()),
        Some(f) => AiError::Network(f.to_string()),
        None => AiError::Network(e.to_string()),
    }
}

impl Via<'_> {
    fn request(req: Req<'_>) -> Result<LlmHttpRequest, AiError> {
        let body = match req.body {
            Some(b) => Some(serde_json::to_vec(b).map_err(|e| AiError::Format(e.to_string()))?),
            None => None,
        };
        Ok(LlmHttpRequest {
            method: if req.get {
                reqwest::Method::GET
            } else {
                reqwest::Method::POST
            },
            url: req.url,
            headers: req
                .headers
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
            body,
            key_at: Some(match req.key {
                KeyAt::Bearer => LlmKeyAt::Bearer,
                KeyAt::Header(h) => LlmKeyAt::Header(h.to_string()),
            }),
        })
    }
}

#[async_trait]
impl Http for Via<'_> {
    async fn send(&self, req: Req<'_>) -> Result<(u16, String), AiError> {
        match self.0.send(Self::request(req)?).await {
            Ok(r) => Ok((r.status, String::from_utf8_lossy(&r.body).into_owned())),
            Err(e) => Err(net(e)),
        }
    }

    async fn send_stream(&self, req: Req<'_>) -> Result<(u16, ByteStream), AiError> {
        use futures_util::StreamExt;
        let r = self.0.send_stream(Self::request(req)?).await.map_err(net)?;
        let body = r.body.map(|piece| piece.map(|b| b.to_vec()).map_err(net));
        Ok((r.status, Box::pin(body)))
    }
}

/// The answer's text, as it arrives, to the feature plugin's tools (which pass it to the page).
struct Text<'a>(&'a dyn LlmTools);

#[async_trait]
impl Live for Text<'_> {
    fn text(&self, delta: &str) {
        self.0.text(delta)
    }
    async fn cancelled(&self) {
        self.0.cancelled().await
    }
}

struct Tools<'a>(&'a dyn LlmTools);

#[async_trait]
impl sealpilot_ai::Tools for Tools<'_> {
    async fn run(&self, call: &sealpilot_ai::Call) -> Result<String, String> {
        self.0.run(&call.name, &call.args).await
    }
}

fn failure(e: AiError) -> anyhow::Error {
    match e {
        AiError::Http { status, message } => LlmFailure::Http { status, message },
        AiError::Network(m) => LlmFailure::Network(m),
        AiError::Format(m) => LlmFailure::Format(m),
        AiError::Refused => LlmFailure::Refused,
        AiError::Stopped(m) => LlmFailure::Stopped(m),
    }
    .into()
}

impl ProtocolProvider {
    fn config(&self, conn: &LlmConnection) -> Config {
        Config {
            protocol: self.0,
            base_url: conn.base_url.trim().to_string(),
            model: conn.model.trim().to_string(),
            max_tokens: conn.max_tokens,
            timeout: if conn.timeout.is_zero() {
                Duration::from_secs(90)
            } else {
                conn.timeout
            },
        }
    }
}

#[async_trait]
impl LlmProvider for ProtocolProvider {
    fn protocol(&self) -> &str {
        self.name()
    }

    async fn chat(
        &self,
        conn: &LlmConnection,
        chat: &LlmChat,
        tools: &dyn LlmTools,
        meter: &dyn LlmMeter,
        http: &dyn LlmHttp,
    ) -> anyhow::Result<LlmAnswer> {
        let cfg = self.config(conn);
        let system: Vec<&str> = chat
            .messages
            .iter()
            .filter(|m| m.role == "system")
            .map(|m| m.content.as_str())
            .collect();
        let history: Vec<Turn> = chat
            .messages
            .iter()
            .filter(|m| m.role != "system")
            .map(|m| Turn {
                role: if m.role == "assistant" {
                    Role::Assistant
                } else {
                    Role::User
                },
                content: m.content.clone(),
            })
            .collect();
        let defs: Vec<Tool> = chat
            .tools
            .iter()
            .map(|t| Tool {
                name: t.name.clone(),
                description: t.description.clone(),
                schema: t.schema.clone(),
            })
            .collect();
        let gate = || meter.gate();
        let record = |u: sealpilot_ai::Usage| {
            meter.record(LlmUsage {
                input: u.input,
                output: u.output,
            })
        };
        let system = system.join("\n\n");
        let steps = chat.max_steps.max(1);
        let a = if tools.wants_text() {
            sealpilot_ai::ask_stream(
                &Via(http),
                &cfg,
                &system,
                &history,
                &defs,
                &Tools(tools),
                steps,
                &gate,
                &record,
                &Text(tools),
            )
            .await
        } else {
            sealpilot_ai::ask(
                &Via(http),
                &cfg,
                &system,
                &history,
                &defs,
                &Tools(tools),
                steps,
                &gate,
                &record,
            )
            .await
        }
        .map_err(failure)?;
        Ok(LlmAnswer {
            text: a.text,
            tools_used: a.tools_used,
            usage: LlmUsage {
                input: a.usage.input,
                output: a.usage.output,
            },
            requests: a.requests,
            truncated: a.truncated,
        })
    }

    async fn models(
        &self,
        conn: &LlmConnection,
        http: &dyn LlmHttp,
    ) -> anyhow::Result<Vec<String>> {
        sealpilot_ai::list_models(&Via(http), &self.config(conn))
            .await
            .map_err(failure)
    }
}
