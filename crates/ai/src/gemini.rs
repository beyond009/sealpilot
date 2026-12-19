//! Google Gemini (`POST {base}/models/{model}:generateContent`).

use crate::{
    join, post, result_text, stream, AiError, Call, Config, Http, KeyAt, Live, Role, Step, Stop,
    Tool, Turn, Usage,
};
use serde_json::{json, Value};

pub(crate) struct Conv {
    system: String,
    contents: Vec<Value>,
    tools: Vec<Value>,
}

impl Conv {
    pub fn new(system: &str, history: &[Turn], tools: &[Tool]) -> Self {
        let contents = history
            .iter()
            .map(|t| {
                let role = match t.role {
                    Role::User => "user",
                    Role::Assistant => "model",
                };
                json!({"role": role, "parts": [{"text": t.content}]})
            })
            .collect();
        let decls: Vec<Value> = tools
            .iter()
            .map(|t| json!({"name": t.name, "description": t.description, "parameters": t.schema}))
            .collect();
        let tools = if decls.is_empty() {
            Vec::new()
        } else {
            vec![json!({"functionDeclarations": decls})]
        };
        Self {
            system: system.to_string(),
            contents,
            tools,
        }
    }

    pub async fn step(
        &mut self,
        http: &dyn Http,
        cfg: &Config,
        live: Option<&dyn Live>,
    ) -> Result<Step, AiError> {
        let mut body = json!({
            "systemInstruction": {"parts": [{"text": self.system}]},
            "contents": self.contents,
        });
        if !self.tools.is_empty() {
            body["tools"] = Value::Array(self.tools.clone());
        }
        if cfg.max_tokens > 0 {
            body["generationConfig"] = json!({"maxOutputTokens": cfg.max_tokens});
        }
        let model = cfg.model.trim().trim_start_matches("models/");
        let key = KeyAt::Header("x-goog-api-key");
        let (v, streamed) = match live {
            None => {
                let url = join(&cfg.base_url, &format!("/models/{model}:generateContent"));
                (post(http, cfg, &url, Vec::new(), key, &body).await?, true)
            }
            Some(live) => {
                let url = join(
                    &cfg.base_url,
                    &format!("/models/{model}:streamGenerateContent?alt=sse"),
                );
                let acc = stream::GeminiAcc::default();
                stream::post_stream(http, cfg, &url, Vec::new(), key, &body, live, acc).await?
            }
        };
        let step = parse(&v)?;
        if let (false, Some(live)) = (streamed, live) {
            live.text(&step.text);
        }
        // Parts go back unchanged: thought signatures must be returned with them.
        if let Some(c) = v.pointer("/candidates/0/content").filter(|c| {
            c.get("parts")
                .and_then(Value::as_array)
                .is_some_and(|p| !p.is_empty())
        }) {
            let mut c = c.clone();
            c["role"] = json!("model");
            self.contents.push(c);
        }
        Ok(step)
    }

    pub fn results(&mut self, results: Vec<(Call, Result<String, String>)>) {
        let parts: Vec<Value> = results
            .iter()
            .map(|(call, r)| {
                let (text, is_error) = result_text(r);
                let key = if is_error { "error" } else { "result" };
                let mut fr = json!({"name": call.name, "response": {key: text}});
                if !call.id.starts_with("gemini_") {
                    fr["id"] = json!(call.id);
                }
                json!({"functionResponse": fr})
            })
            .collect();
        self.contents.push(json!({"role": "user", "parts": parts}));
    }
}

pub(crate) fn parse(v: &Value) -> Result<Step, AiError> {
    let usage = Usage {
        input: v
            .pointer("/usageMetadata/promptTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output: v
            .pointer("/usageMetadata/candidatesTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            + v.pointer("/usageMetadata/thoughtsTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(0),
    };
    let Some(cand) = v.pointer("/candidates/0") else {
        // A blocked prompt has no candidates.
        if v.pointer("/promptFeedback/blockReason").is_some() {
            return Ok(Step {
                text: String::new(),
                calls: Vec::new(),
                stop: Stop::Refused,
                usage,
            });
        }
        return Err(AiError::Format("no candidates".into()));
    };
    let mut text = String::new();
    let mut calls = Vec::new();
    for (i, p) in cand
        .pointer("/content/parts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        if p.get("thought").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if let Some(t) = p.get("text").and_then(Value::as_str) {
            text.push_str(t);
        }
        if let Some(fc) = p.get("functionCall") {
            calls.push(Call {
                id: fc
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("gemini_{i}")),
                name: fc
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                args: fc.get("args").cloned().unwrap_or(json!({})),
            });
        }
    }
    let stop = if !calls.is_empty() {
        Stop::Tools
    } else {
        match cand.get("finishReason").and_then(Value::as_str) {
            Some("MAX_TOKENS") => Stop::Length,
            Some("SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII") => {
                Stop::Refused
            }
            _ => Stop::Done,
        }
    };
    Ok(Step {
        text,
        calls,
        stop,
        usage,
    })
}
