//! Streamed answers: server-sent events in, the same response JSON the non-streamed request would have returned
//! out, with the visible text handed to a [`Live`] sink as it arrives. Each protocol has an accumulator that
//! rebuilds its own response format, so the conversation keeps exactly what the provider sent (reasoning text,
//! thinking blocks and their signatures, thought signatures).

use futures_util::future::{select, Either};
use futures_util::StreamExt;
use serde_json::{json, Map, Value};

use crate::{error_message, read, AiError, Config, Http, KeyAt, Live, Req};

/// Splits a byte stream into server-sent events: `(event name, data)`.
#[derive(Default)]
pub(crate) struct Sse {
    buf: Vec<u8>,
}

impl Sse {
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Vec<(String, String)> {
        self.buf.extend(bytes.iter().filter(|b| **b != b'\r'));
        let mut out = Vec::new();
        while let Some(end) = self.buf.windows(2).position(|w| w == b"\n\n") {
            let block: Vec<u8> = self.buf.drain(..end + 2).collect();
            if let Some(ev) = event(&block) {
                out.push(ev);
            }
        }
        out
    }

    /// What is left when the stream ends without a closing blank line.
    pub(crate) fn finish(&mut self) -> Option<(String, String)> {
        let block = std::mem::take(&mut self.buf);
        event(&block)
    }
}

fn event(block: &[u8]) -> Option<(String, String)> {
    let text = String::from_utf8_lossy(block);
    let mut name = String::new();
    let mut data: Vec<&str> = Vec::new();
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("event:") {
            name = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("data:") {
            data.push(v.strip_prefix(' ').unwrap_or(v));
        }
    }
    (!data.is_empty()).then(|| (name, data.join("\n")))
}

/// Rebuilds one protocol's response from its stream events.
pub(crate) trait Acc {
    /// One event; returns visible text that arrived with it.
    fn event(&mut self, name: &str, v: &Value) -> Result<Option<String>, AiError>;
    /// The response as the non-streamed request would have returned it.
    fn finish(self) -> Value;
}

/// POST with `stream` on and read the events into `acc`, passing visible text to `live`. Returns the rebuilt
/// response, and whether it really was streamed (a server that ignores `stream` answers with plain JSON).
/// Stops, dropping the request (which closes the connection), as soon as `live` is cancelled.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn post_stream<A: Acc>(
    http: &dyn Http,
    cfg: &Config,
    url: &str,
    headers: Vec<(&'static str, String)>,
    key: KeyAt,
    body: &Value,
    live: &dyn Live,
    mut acc: A,
) -> Result<(Value, bool), AiError> {
    let mut cancel = live.cancelled();
    let send = http.send_stream(Req {
        get: false,
        url: url.to_string(),
        headers,
        body: Some(body),
        key,
        timeout: cfg.timeout,
    });
    let (status, mut chunks) = match select(send, cancel.as_mut()).await {
        Either::Left((r, _)) => r?,
        Either::Right(_) => return Err(AiError::Stopped("stopped".into())),
    };
    let mut raw = Vec::new();
    let ok = (200..300).contains(&status);
    // Unknown until the first byte that is not white space: `{` is a plain JSON answer.
    let mut plain: Option<bool> = if ok { None } else { Some(true) };
    let mut sse = Sse::default();
    loop {
        let next = match select(chunks.next(), cancel.as_mut()).await {
            Either::Left((n, _)) => n,
            Either::Right(_) => return Err(AiError::Stopped("stopped".into())),
        };
        let Some(chunk) = next else { break };
        let chunk = chunk?;
        if plain.is_none() {
            if let Some(b) = chunk.iter().find(|b| !b.is_ascii_whitespace()) {
                plain = Some(*b == b'{' || *b == b'[');
            }
        }
        if plain != Some(false) {
            raw.extend_from_slice(&chunk);
            continue;
        }
        for (name, data) in sse.push(&chunk) {
            feed(&mut acc, live, &name, &data)?;
        }
    }
    if plain == Some(false) {
        if let Some((name, data)) = sse.finish() {
            feed(&mut acc, live, &name, &data)?;
        }
        return Ok((acc.finish(), true));
    }
    let v = read((status, String::from_utf8_lossy(&raw).into_owned()))?;
    Ok((v, false))
}

fn feed<A: Acc>(acc: &mut A, live: &dyn Live, name: &str, data: &str) -> Result<(), AiError> {
    let data = data.trim();
    if data.is_empty() || data == "[DONE]" {
        return Ok(());
    }
    let v: Value = serde_json::from_str(data).map_err(|_| AiError::Format(crate::snippet(data)))?;
    if let Some(t) = acc.event(name, &v)? {
        if !t.is_empty() {
            live.text(&t);
        }
    }
    Ok(())
}

/// An error a server sent inside the stream (`{"error": …}`), as the plain request would have reported it.
fn stream_error(v: &Value) -> Option<AiError> {
    let e = v.get("error").filter(|e| !e.is_null())?;
    let status = e
        .get("code")
        .and_then(Value::as_u64)
        .and_then(|c| u16::try_from(c).ok())
        .filter(|c| (400..600).contains(c))
        .or_else(|| match e.get("type").and_then(Value::as_str) {
            Some("overloaded_error") => Some(529),
            Some("rate_limit_error") => Some(429),
            Some("invalid_request_error") => Some(400),
            _ => None,
        })
        .unwrap_or(500);
    Some(AiError::Http {
        status,
        message: error_message(&v.to_string()),
    })
}

// ---------- OpenAI Chat Completions ----------

#[derive(Default)]
pub(crate) struct OpenAiAcc {
    content: String,
    reasoning: String,
    refusal: String,
    calls: Vec<Value>,
    finish: Option<String>,
    usage: Option<Value>,
    /// Bytes of the visible text already handed out.
    shown: usize,
}

impl OpenAiAcc {
    /// The content without a leading `<think>…</think>` (local reasoning models); `None` while still inside it.
    fn visible(&self) -> Option<&str> {
        let t = self.content.trim_start();
        if t.is_empty() {
            return Some("");
        }
        if let Some(rest) = t.strip_prefix("<think>") {
            return rest
                .find("</think>")
                .map(|end| rest[end + "</think>".len()..].trim_start());
        }
        if "<think>".starts_with(t) {
            return None;
        }
        Some(&self.content)
    }
}

impl Acc for OpenAiAcc {
    fn event(&mut self, _: &str, v: &Value) -> Result<Option<String>, AiError> {
        if let Some(e) = stream_error(v) {
            return Err(e);
        }
        if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
            self.usage = Some(u.clone());
        }
        let Some(choice) = v.pointer("/choices/0") else {
            return Ok(None);
        };
        if let Some(f) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish = Some(f.to_string());
        }
        let Some(d) = choice.get("delta") else {
            return Ok(None);
        };
        if let Some(s) = d.get("reasoning_content").and_then(Value::as_str) {
            self.reasoning.push_str(s);
        }
        if let Some(s) = d.get("refusal").and_then(Value::as_str) {
            self.refusal.push_str(s);
        }
        for (pos, tc) in d
            .get("tool_calls")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let i = tc
                .get("index")
                .and_then(Value::as_u64)
                .map(|i| i as usize)
                .unwrap_or(pos);
            while self.calls.len() <= i {
                self.calls
                    .push(json!({"type": "function", "function": {"name": "", "arguments": ""}}));
            }
            let c = &mut self.calls[i];
            if let Some(id) = tc.get("id").and_then(Value::as_str) {
                c["id"] = json!(id);
            }
            if let Some(n) = tc.pointer("/function/name").and_then(Value::as_str) {
                if c["function"]["name"].as_str().is_none_or(str::is_empty) {
                    c["function"]["name"] = json!(n);
                }
            }
            match tc.pointer("/function/arguments") {
                Some(Value::String(a)) => {
                    let s = format!("{}{a}", c["function"]["arguments"].as_str().unwrap_or(""));
                    c["function"]["arguments"] = json!(s);
                }
                Some(o @ Value::Object(_)) => c["function"]["arguments"] = json!(o.to_string()),
                _ => {}
            }
        }
        let Some(s) = d.get("content").and_then(Value::as_str) else {
            return Ok(None);
        };
        self.content.push_str(s);
        let shown = self.shown;
        let Some(vis) = self.visible() else {
            return Ok(None);
        };
        if vis.len() <= shown || !vis.is_char_boundary(shown) {
            return Ok(None);
        }
        let new = vis[shown..].to_string();
        self.shown = vis.len();
        Ok(Some(new))
    }

    fn finish(self) -> Value {
        let mut msg = json!({"role": "assistant", "content": if self.content.is_empty() && !self.calls.is_empty() { Value::Null } else { json!(self.content) }});
        if !self.calls.is_empty() {
            msg["tool_calls"] = Value::Array(self.calls);
        }
        if !self.reasoning.is_empty() {
            msg["reasoning_content"] = json!(self.reasoning);
        }
        if !self.refusal.is_empty() {
            msg["refusal"] = json!(self.refusal);
        }
        json!({
            "choices": [{"message": msg, "finish_reason": self.finish}],
            "usage": self.usage.unwrap_or(Value::Null),
        })
    }
}

// ---------- Anthropic Messages ----------

#[derive(Default)]
pub(crate) struct AnthropicAcc {
    blocks: Vec<Value>,
    json: Vec<String>,
    stop: Option<String>,
    usage: Map<String, Value>,
}

impl Acc for AnthropicAcc {
    fn event(&mut self, name: &str, v: &Value) -> Result<Option<String>, AiError> {
        let kind = v.get("type").and_then(Value::as_str).unwrap_or(name);
        if kind == "error" {
            return Err(stream_error(v).unwrap_or(AiError::Http {
                status: 500,
                message: "no details".into(),
            }));
        }
        let index = v
            .get("index")
            .and_then(Value::as_u64)
            .map(|i| i as usize)
            .unwrap_or(0);
        match kind {
            "message_start" => {
                if let Some(Value::Object(u)) = v.pointer("/message/usage") {
                    self.usage.extend(u.clone());
                }
            }
            "content_block_start" => {
                while self.blocks.len() <= index {
                    self.blocks.push(Value::Null);
                    self.json.push(String::new());
                }
                let mut b = v.get("content_block").cloned().unwrap_or(json!({}));
                let first = if b.get("type").and_then(Value::as_str) == Some("text") {
                    b.get("text").and_then(Value::as_str).map(str::to_string)
                } else {
                    None
                };
                if b.get("type").and_then(Value::as_str) == Some("tool_use") {
                    b["input"] = json!({});
                }
                self.blocks[index] = b;
                return Ok(first);
            }
            "content_block_delta" => {
                let Some(b) = self.blocks.get_mut(index) else {
                    return Ok(None);
                };
                let d = v.get("delta").cloned().unwrap_or(Value::Null);
                let append = |b: &mut Value, key: &str, s: &str| {
                    let cur = b.get(key).and_then(Value::as_str).unwrap_or("").to_string();
                    b[key] = json!(cur + s);
                };
                match d.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        let t = d.get("text").and_then(Value::as_str).unwrap_or("");
                        append(b, "text", t);
                        return Ok(Some(t.to_string()));
                    }
                    Some("input_json_delta") => {
                        self.json[index]
                            .push_str(d.get("partial_json").and_then(Value::as_str).unwrap_or(""));
                    }
                    Some("thinking_delta") => append(
                        b,
                        "thinking",
                        d.get("thinking").and_then(Value::as_str).unwrap_or(""),
                    ),
                    Some("signature_delta") => append(
                        b,
                        "signature",
                        d.get("signature").and_then(Value::as_str).unwrap_or(""),
                    ),
                    _ => {}
                }
            }
            "content_block_stop" => {
                if let Some(b) = self.blocks.get_mut(index) {
                    if b.get("type").and_then(Value::as_str) == Some("tool_use") {
                        let raw = self.json[index].trim();
                        b["input"] = if raw.is_empty() {
                            json!({})
                        } else {
                            serde_json::from_str(raw).unwrap_or_else(|_| json!({"_unparsed": raw}))
                        };
                    }
                }
            }
            "message_delta" => {
                if let Some(s) = v.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.stop = Some(s.to_string());
                }
                if let Some(Value::Object(u)) = v.get("usage") {
                    for (k, x) in u {
                        if !x.is_null() {
                            self.usage.insert(k.clone(), x.clone());
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(None)
    }

    fn finish(self) -> Value {
        let content: Vec<Value> = self.blocks.into_iter().filter(|b| !b.is_null()).collect();
        json!({"content": content, "stop_reason": self.stop, "usage": Value::Object(self.usage)})
    }
}

// ---------- Gemini ----------

#[derive(Default)]
pub(crate) struct GeminiAcc {
    parts: Vec<Value>,
    candidate: bool,
    finish: Option<String>,
    usage: Option<Value>,
    feedback: Option<Value>,
}

/// A part that is only text (and perhaps the thought flag), which can be joined with the one before.
fn plain_text(p: &Value) -> bool {
    p.as_object()
        .is_some_and(|o| o.contains_key("text") && o.keys().all(|k| k == "text" || k == "thought"))
}

impl Acc for GeminiAcc {
    fn event(&mut self, _: &str, v: &Value) -> Result<Option<String>, AiError> {
        if let Some(e) = stream_error(v) {
            return Err(e);
        }
        if let Some(u) = v.get("usageMetadata").filter(|u| !u.is_null()) {
            self.usage = Some(u.clone());
        }
        if let Some(f) = v.get("promptFeedback").filter(|f| !f.is_null()) {
            self.feedback = Some(f.clone());
        }
        let Some(c) = v.pointer("/candidates/0") else {
            return Ok(None);
        };
        self.candidate = true;
        if let Some(f) = c.get("finishReason").and_then(Value::as_str) {
            self.finish = Some(f.to_string());
        }
        let mut shown = String::new();
        for p in c
            .pointer("/content/parts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let thought = p.get("thought").and_then(Value::as_bool) == Some(true);
            if let (false, Some(t)) = (thought, p.get("text").and_then(Value::as_str)) {
                shown.push_str(t);
            }
            match self.parts.last_mut() {
                Some(last)
                    if plain_text(p)
                        && plain_text(last)
                        && last.get("thought") == p.get("thought") =>
                {
                    let t = format!(
                        "{}{}",
                        last["text"].as_str().unwrap_or(""),
                        p["text"].as_str().unwrap_or("")
                    );
                    last["text"] = json!(t);
                }
                _ => self.parts.push(p.clone()),
            }
        }
        Ok(Some(shown))
    }

    fn finish(self) -> Value {
        let mut v = json!({});
        if self.candidate {
            v["candidates"] = json!([{
                "content": {"role": "model", "parts": self.parts},
                "finishReason": self.finish,
            }]);
        }
        if let Some(u) = self.usage {
            v["usageMetadata"] = u;
        }
        if let Some(f) = self.feedback {
            v["promptFeedback"] = f;
        }
        v
    }
}
