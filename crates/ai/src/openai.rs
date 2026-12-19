//! OpenAI Chat Completions (`POST {base}/chat/completions`), the format most vendors and local servers accept.

use crate::{
    join, post, result_text, stream, AiError, Call, Config, Http, KeyAt, Live, Role, Step, Stop,
    Tool, Turn, Usage,
};
use serde_json::{json, Value};

pub(crate) struct Conv {
    messages: Vec<Value>,
    tools: Vec<Value>,
}

impl Conv {
    pub fn new(system: &str, history: &[Turn], tools: &[Tool]) -> Self {
        let mut messages = vec![json!({"role": "system", "content": system})];
        for t in history {
            let role = match t.role {
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            messages.push(json!({"role": role, "content": t.content}));
        }
        let tools = tools
            .iter()
            .map(|t| {
                json!({"type": "function", "function": {
                    "name": t.name, "description": t.description, "parameters": t.schema,
                }})
            })
            .collect();
        Self { messages, tools }
    }

    pub async fn step(
        &mut self,
        http: &dyn Http,
        cfg: &Config,
        live: Option<&dyn Live>,
    ) -> Result<Step, AiError> {
        let mut body = json!({"model": cfg.model, "messages": self.messages});
        if !self.tools.is_empty() {
            body["tools"] = Value::Array(self.tools.clone());
        }
        if cfg.max_tokens > 0 {
            body["max_tokens"] = json!(cfg.max_tokens);
        }
        let url = join(&cfg.base_url, "/chat/completions");
        let (v, streamed) = match live {
            None => (
                post(http, cfg, &url, Vec::new(), KeyAt::Bearer, &body).await?,
                true,
            ),
            Some(live) => {
                body["stream"] = json!(true);
                body["stream_options"] = json!({"include_usage": true});
                let acc = stream::OpenAiAcc::default();
                stream::post_stream(http, cfg, &url, Vec::new(), KeyAt::Bearer, &body, live, acc)
                    .await?
            }
        };
        let (step, assistant) = parse(&v)?;
        if let (false, Some(live)) = (streamed, live) {
            live.text(&step.text);
        }
        self.messages.push(assistant);
        Ok(step)
    }

    pub fn results(&mut self, results: Vec<(Call, Result<String, String>)>) {
        for (call, r) in results {
            let (text, _) = result_text(&r);
            self.messages
                .push(json!({"role": "tool", "tool_call_id": call.id, "content": text}));
        }
    }
}

/// The step, and the assistant message to keep in the conversation.
pub(crate) fn parse(v: &Value) -> Result<(Step, Value), AiError> {
    let choice = v
        .pointer("/choices/0")
        .ok_or_else(|| AiError::Format("no choices".into()))?;
    let msg = choice
        .get("message")
        .ok_or_else(|| AiError::Format("no message".into()))?;
    let text = match msg.get("content") {
        Some(Value::String(s)) => s.clone(),
        // Some servers return content parts.
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    };
    let text = strip_think(&text);
    let mut calls = Vec::new();
    for (i, c) in msg
        .get("tool_calls")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let name = c
            .pointer("/function/name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let raw = c.pointer("/function/arguments");
        let args = match raw {
            Some(Value::String(s)) if s.trim().is_empty() => json!({}),
            Some(Value::String(s)) => {
                serde_json::from_str(s).unwrap_or_else(|_| json!({"_unparsed": s}))
            }
            Some(o @ Value::Object(_)) => o.clone(),
            _ => json!({}),
        };
        let id = c
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("call_{i}"));
        calls.push(Call { id, name, args });
    }
    let finish = choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .unwrap_or("");
    let stop = if !calls.is_empty() {
        Stop::Tools
    } else {
        match finish {
            "length" => Stop::Length,
            "content_filter" => Stop::Refused,
            _ if msg.get("refusal").and_then(Value::as_str).is_some() => Stop::Refused,
            _ => Stop::Done,
        }
    };
    let usage = Usage {
        input: v
            .pointer("/usage/prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output: v
            .pointer("/usage/completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    };
    // Keep only what every server accepts back, plus the reasoning text that DeepSeek and Kimi
    // require in a tool-calling turn.
    let mut assistant =
        json!({"role": "assistant", "content": msg.get("content").cloned().unwrap_or(Value::Null)});
    if let Some(tc) = msg.get("tool_calls").filter(|t| !t.is_null()) {
        let mut tc = tc.clone();
        // Ids are required when sent back; fill the ones a server left out, matching `calls`.
        if let Some(arr) = tc.as_array_mut() {
            for (i, c) in arr.iter_mut().enumerate() {
                if c.get("id").and_then(Value::as_str).is_none() {
                    c["id"] = json!(format!("call_{i}"));
                }
                if c.get("type").is_none() {
                    c["type"] = json!("function");
                }
                if let Some(Value::Object(_)) = c.pointer("/function/arguments") {
                    let s = c["function"]["arguments"].to_string();
                    c["function"]["arguments"] = json!(s);
                }
            }
        }
        assistant["tool_calls"] = tc;
    }
    if let Some(r) = msg.get("reasoning_content").filter(|r| !r.is_null()) {
        assistant["reasoning_content"] = r.clone();
    }
    Ok((
        Step {
            text,
            calls,
            stop,
            usage,
        },
        assistant,
    ))
}

/// Local reasoning models (e.g. through Ollama) put their reasoning inside `<think>…</think>`.
fn strip_think(s: &str) -> String {
    let t = s.trim_start();
    if let Some(rest) = t.strip_prefix("<think>") {
        if let Some(end) = rest.find("</think>") {
            return rest[end + "</think>".len()..].trim_start().to_string();
        }
    }
    s.to_string()
}
