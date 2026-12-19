//! Anthropic Messages (`POST {base}/v1/messages`): Claude, and vendors' Anthropic-compatible endpoints.

use crate::{
    join, post, result_text, stream, AiError, Call, Config, Http, KeyAt, Live, Role, Step, Stop,
    Tool, Turn, Usage,
};
use serde_json::{json, Value};

/// Used when the settings leave the output cap at 0; the protocol requires one.
const DEFAULT_MAX_TOKENS: u32 = 8192;

/// Whether `base_url` is Anthropic's own API, which supports automatic prompt caching.
pub(crate) fn caches(base_url: &str) -> bool {
    reqwest::Url::parse(base_url.trim())
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.eq_ignore_ascii_case("api.anthropic.com"))
        })
        .unwrap_or(false)
}

pub(crate) struct Conv {
    system: String,
    messages: Vec<Value>,
    tools: Vec<Value>,
}

impl Conv {
    pub fn new(system: &str, history: &[Turn], tools: &[Tool]) -> Self {
        let messages = history
            .iter()
            .map(|t| {
                let role = match t.role {
                    Role::User => "user",
                    Role::Assistant => "assistant",
                };
                json!({"role": role, "content": t.content})
            })
            .collect();
        let tools = tools
            .iter()
            .map(
                |t| json!({"name": t.name, "description": t.description, "input_schema": t.schema}),
            )
            .collect();
        Self {
            system: system.to_string(),
            messages,
            tools,
        }
    }

    pub async fn step(
        &mut self,
        http: &dyn Http,
        cfg: &Config,
        live: Option<&dyn Live>,
    ) -> Result<Step, AiError> {
        let max = if cfg.max_tokens > 0 {
            cfg.max_tokens
        } else {
            DEFAULT_MAX_TOKENS
        };
        let mut body = json!({
            "model": cfg.model,
            "max_tokens": max,
            "system": self.system,
            "messages": self.messages,
        });
        if !self.tools.is_empty() {
            body["tools"] = Value::Array(self.tools.clone());
        }
        // The system prompt and tools repeat on every step and every question: cache them.
        // Only Anthropic's own API is sent this; other vendors' compatible endpoints may reject it.
        if caches(&cfg.base_url) {
            body["cache_control"] = json!({"type": "ephemeral"});
        }
        let headers = vec![("anthropic-version", "2023-06-01".to_string())];
        let url = join(&cfg.base_url, "/v1/messages");
        let key = KeyAt::Header("x-api-key");
        let (v, streamed) = match live {
            None => (post(http, cfg, &url, headers, key, &body).await?, true),
            Some(live) => {
                body["stream"] = json!(true);
                let acc = stream::AnthropicAcc::default();
                stream::post_stream(http, cfg, &url, headers, key, &body, live, acc).await?
            }
        };
        let step = parse(&v)?;
        if let (false, Some(live)) = (streamed, live) {
            live.text(&step.text);
        }
        // The whole content goes back unchanged: thinking blocks must be returned as they came.
        let content = v.get("content").cloned().unwrap_or(json!([]));
        if content.as_array().is_some_and(|c| !c.is_empty()) {
            self.messages
                .push(json!({"role": "assistant", "content": content}));
        }
        Ok(step)
    }

    pub fn results(&mut self, results: Vec<(Call, Result<String, String>)>) {
        // All results of one turn go back in a single user message.
        let blocks: Vec<Value> = results
            .iter()
            .map(|(call, r)| {
                let (text, is_error) = result_text(r);
                json!({"type": "tool_result", "tool_use_id": call.id, "content": text, "is_error": is_error})
            })
            .collect();
        self.messages
            .push(json!({"role": "user", "content": blocks}));
    }
}

pub(crate) fn parse(v: &Value) -> Result<Step, AiError> {
    let content = v
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| AiError::Format("no content".into()))?;
    let mut text = String::new();
    let mut calls = Vec::new();
    for b in content {
        match b.get("type").and_then(Value::as_str) {
            Some("text") => text.push_str(b.get("text").and_then(Value::as_str).unwrap_or("")),
            Some("tool_use") => calls.push(Call {
                id: b
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                name: b
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                args: b.get("input").cloned().unwrap_or(json!({})),
            }),
            // thinking, redacted_thinking and any newer block types are kept but not shown.
            _ => {}
        }
    }
    let stop = match v.get("stop_reason").and_then(Value::as_str) {
        Some("tool_use") => Stop::Tools,
        Some("max_tokens") => Stop::Length,
        Some("refusal") => Stop::Refused,
        _ if !calls.is_empty() => Stop::Tools,
        _ => Stop::Done,
    };
    let usage = Usage {
        input: v
            .pointer("/usage/input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            + v.pointer("/usage/cache_read_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0)
            + v.pointer("/usage/cache_creation_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        output: v
            .pointer("/usage/output_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    };
    Ok(Step {
        text,
        calls,
        stop,
        usage,
    })
}
