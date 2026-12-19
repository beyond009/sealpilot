//! Streamed answers for each protocol against a scripted transport: the text as it arrives, tool calls with
//! their arguments in pieces, what goes back to the model, a stop mid-answer and the plain-JSON fallback.

use super::*;
use serde_json::json;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// A piece that never arrives: the stream waits there until it is dropped.
const HANG: &str = "<hang>";

/// Answers each request with the next script: a status and the body in pieces. Records each request.
#[derive(Default)]
struct Scripted {
    scripts: Mutex<VecDeque<(u16, Vec<String>)>>,
    seen: Mutex<Vec<(String, Value)>>,
    /// A body was dropped before its end.
    dropped: Arc<AtomicBool>,
}

impl Scripted {
    fn new(scripts: Vec<Vec<String>>) -> Self {
        Scripted {
            scripts: Mutex::new(scripts.into_iter().map(|s| (200, s)).collect()),
            ..Default::default()
        }
    }
    fn bodies(&self) -> Vec<Value> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|(_, b)| b.clone())
            .collect()
    }
    fn urls(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|(u, _)| u.clone())
            .collect()
    }
}

struct Guard(Arc<AtomicBool>, bool);
impl Drop for Guard {
    fn drop(&mut self) {
        if !self.1 {
            self.0.store(true, Ordering::SeqCst);
        }
    }
}
impl Guard {
    fn finish(&mut self) {
        self.1 = true;
    }
}

#[async_trait::async_trait]
impl Http for Scripted {
    async fn send(&self, _: Req<'_>) -> Result<(u16, String), AiError> {
        panic!("a streamed chat sends with send_stream")
    }
    async fn send_stream(&self, req: Req<'_>) -> Result<(u16, ByteStream), AiError> {
        self.seen
            .lock()
            .unwrap()
            .push((req.url.clone(), req.body.cloned().unwrap_or(Value::Null)));
        let (status, pieces) = self.scripts.lock().unwrap().pop_front().expect("a script");
        let guard = Guard(self.dropped.clone(), false);
        let s = futures_util::stream::unfold(
            (pieces.into_iter(), guard),
            |(mut it, mut guard)| async move {
                match it.next() {
                    None => {
                        guard.finish();
                        None
                    }
                    Some(p) if p == HANG => {
                        std::future::pending::<()>().await;
                        None
                    }
                    Some(p) => Some((Ok(p.into_bytes()), (it, guard))),
                }
            },
        );
        Ok((status, Box::pin(s)))
    }
}

/// Collects the text; with `stop_after`, asks to stop once that much has arrived.
#[derive(Default)]
struct Collect {
    text: Mutex<String>,
    stop_after: Option<usize>,
}

#[async_trait::async_trait]
impl Live for Collect {
    fn text(&self, delta: &str) {
        self.text.lock().unwrap().push_str(delta);
    }
    async fn cancelled(&self) {
        let Some(n) = self.stop_after else {
            return std::future::pending().await;
        };
        while self.text.lock().unwrap().len() < n {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

struct Summary;

#[async_trait::async_trait]
impl Tools for Summary {
    async fn run(&self, call: &Call) -> Result<String, String> {
        Ok(format!(
            "net for {} is -42",
            call.args["inst"].as_str().unwrap_or("?")
        ))
    }
}

fn tool_defs() -> Vec<Tool> {
    vec![Tool {
        name: "summary".into(),
        description: "Results for one instrument".into(),
        schema: json!({"type": "object", "properties": {"inst": {"type": "string"}}}),
    }]
}

fn config(protocol: Protocol) -> Config {
    Config {
        protocol,
        base_url: "https://models.example.com/v1".into(),
        model: "m1".into(),
        max_tokens: 0,
        timeout: Duration::from_secs(5),
    }
}

/// Server-sent events from JSON values, then cut into pieces of `n` bytes (cutting lines and events apart).
fn sse(events: &[(Option<&str>, Value)], n: usize) -> Vec<String> {
    let mut all = String::new();
    for (name, v) in events {
        if let Some(name) = name {
            all.push_str(&format!("event: {name}\r\n"));
        }
        all.push_str(&format!("data: {v}\r\n\r\n"));
    }
    let bytes = all.into_bytes();
    bytes
        .chunks(n)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect()
}

async fn ask_live(http: &Scripted, protocol: Protocol, live: &Collect) -> Result<Answer, AiError> {
    ask_stream(
        http,
        &config(protocol),
        "You are a test.",
        &[Turn {
            role: Role::User,
            content: "How did BTC do?".into(),
        }],
        &tool_defs(),
        &Summary,
        5,
        &|| Ok(()),
        &|_| {},
        live,
    )
    .await
}

fn oa(delta: Value) -> (Option<&'static str>, Value) {
    (None, json!({"choices": [{"index": 0, "delta": delta}]}))
}

#[tokio::test]
async fn openai_streams_the_text_and_rebuilds_tool_calls() {
    let first = sse(
        &[
            oa(json!({"role": "assistant", "reasoning_content": "Need the "})),
            oa(json!({"reasoning_content": "BTC figures."})),
            oa(
                json!({"tool_calls": [{"index": 0, "id": "c1", "type": "function", "function": {"name": "summary", "arguments": "{\"in"}}]}),
            ),
            oa(json!({"tool_calls": [{"index": 0, "function": {"arguments": "st\":\"BTC\"}"}}]})),
            (
                None,
                json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}),
            ),
            (
                None,
                json!({"choices": [], "usage": {"prompt_tokens": 50, "completion_tokens": 9}}),
            ),
        ],
        7,
    );
    let mut second = sse(
        &[
            oa(json!({"content": "<think>tally"})),
            oa(json!({"content": "</think>\n\nBTC "})),
            oa(json!({"content": "longs lost **40**."})),
            oa(json!({"content": "\n"})),
            (
                None,
                json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 70, "completion_tokens": 6}}),
            ),
        ],
        11,
    );
    second.push("data: [DONE]\n\n".into());
    let http = Scripted::new(vec![first, second]);
    let live = Collect::default();
    let a = ask_live(&http, Protocol::OpenAi, &live).await.unwrap();
    assert_eq!(a.text, "BTC longs lost **40**.");
    assert_eq!(
        *live.text.lock().unwrap(),
        a.text,
        "the pieces add up to the answer"
    );
    assert_eq!(a.tools_used, ["summary"]);
    assert_eq!(
        a.usage,
        Usage {
            input: 120,
            output: 15
        }
    );
    let bodies = http.bodies();
    assert_eq!(bodies[0]["stream"], true);
    assert_eq!(bodies[0]["stream_options"]["include_usage"], true);
    let back = &bodies[1]["messages"][2];
    assert_eq!(
        back["tool_calls"][0]["function"]["arguments"],
        "{\"inst\":\"BTC\"}"
    );
    assert_eq!(back["tool_calls"][0]["id"], "c1");
    assert_eq!(back["reasoning_content"], "Need the BTC figures.");
    assert_eq!(bodies[1]["messages"][3]["content"], "net for BTC is -42");
}

#[tokio::test]
async fn anthropic_streams_text_and_returns_thinking_and_tool_use_unchanged() {
    let first = sse(
        &[
            (
                Some("message_start"),
                json!({"type": "message_start", "message": {"usage": {"input_tokens": 10, "output_tokens": 1}}}),
            ),
            (
                Some("content_block_start"),
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
            ),
            (
                Some("content_block_delta"),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Look it up."}}),
            ),
            (
                Some("content_block_delta"),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "SIG"}}),
            ),
            (
                Some("content_block_stop"),
                json!({"type": "content_block_stop", "index": 0}),
            ),
            (Some("ping"), json!({"type": "ping"})),
            (
                Some("content_block_start"),
                json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
            ),
            (
                Some("content_block_delta"),
                json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Let me check. "}}),
            ),
            (
                Some("content_block_stop"),
                json!({"type": "content_block_stop", "index": 1}),
            ),
            (
                Some("content_block_start"),
                json!({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "t1", "name": "summary", "input": {}}}),
            ),
            (
                Some("content_block_delta"),
                json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{\"in"}}),
            ),
            (
                Some("content_block_delta"),
                json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "st\": \"ETH\"}"}}),
            ),
            (
                Some("content_block_stop"),
                json!({"type": "content_block_stop", "index": 2}),
            ),
            (
                Some("message_delta"),
                json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 30}}),
            ),
            (Some("message_stop"), json!({"type": "message_stop"})),
        ],
        13,
    );
    let second = sse(
        &[
            (
                Some("message_start"),
                json!({"type": "message_start", "message": {"usage": {"input_tokens": 40, "output_tokens": 1}}}),
            ),
            (
                Some("content_block_start"),
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            ),
            (
                Some("content_block_delta"),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "ETH net "}}),
            ),
            (
                Some("content_block_delta"),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "is -42."}}),
            ),
            (
                Some("content_block_stop"),
                json!({"type": "content_block_stop", "index": 0}),
            ),
            (
                Some("message_delta"),
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 5}}),
            ),
        ],
        64,
    );
    let http = Scripted::new(vec![first, second]);
    let live = Collect::default();
    let a = ask_live(&http, Protocol::Anthropic, &live).await.unwrap();
    assert_eq!(a.text, "Let me check.\n\nETH net is -42.");
    assert_eq!(*live.text.lock().unwrap(), a.text);
    assert_eq!(
        a.usage,
        Usage {
            input: 50,
            output: 35
        }
    );
    let bodies = http.bodies();
    assert_eq!(bodies[0]["stream"], true);
    let content = &bodies[1]["messages"][1]["content"];
    assert_eq!(
        content[0],
        json!({"type": "thinking", "thinking": "Look it up.", "signature": "SIG"})
    );
    assert_eq!(content[2]["input"], json!({"inst": "ETH"}));
    assert_eq!(bodies[1]["messages"][2]["content"][0]["tool_use_id"], "t1");
}

#[tokio::test]
async fn gemini_streams_from_the_sse_endpoint_and_keeps_thought_signatures() {
    let first = sse(
        &[
            (
                None,
                json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "pondering", "thought": true}]}}]}),
            ),
            (
                None,
                json!({"candidates": [{"content": {"role": "model", "parts": [{"functionCall": {"name": "summary", "args": {"inst": "SOL"}}, "thoughtSignature": "TS"}]}, "finishReason": "STOP"}],
                          "usageMetadata": {"promptTokenCount": 20, "candidatesTokenCount": 4}}),
            ),
        ],
        9,
    );
    let second = sse(
        &[
            (
                None,
                json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "SOL net "}]}}]}),
            ),
            (
                None,
                json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "is -42."}]}, "finishReason": "STOP"}],
                          "usageMetadata": {"promptTokenCount": 30, "candidatesTokenCount": 5}}),
            ),
        ],
        16,
    );
    let http = Scripted::new(vec![first, second]);
    let live = Collect::default();
    let a = ask_live(&http, Protocol::Gemini, &live).await.unwrap();
    assert_eq!(a.text, "SOL net is -42.");
    assert_eq!(*live.text.lock().unwrap(), a.text, "thoughts are not shown");
    assert!(http.urls()[0].ends_with("/models/m1:streamGenerateContent?alt=sse"));
    let back = &http.bodies()[1]["contents"][1]["parts"];
    assert_eq!(back[1]["thoughtSignature"], "TS");
    assert_eq!(
        http.bodies()[1]["contents"][2]["parts"][0]["functionResponse"]["response"]["result"],
        "net for SOL is -42"
    );
    // The two text pieces came back as one part.
    assert_eq!(
        a.usage,
        Usage {
            input: 50,
            output: 9
        }
    );
}

#[tokio::test]
async fn a_stop_mid_answer_drops_the_request() {
    let mut pieces = sse(&[oa(json!({"content": "Hello"}))], 1000);
    pieces.push(HANG.into());
    let http = Scripted::new(vec![pieces]);
    let live = Collect {
        stop_after: Some(1),
        ..Default::default()
    };
    let e = tokio::time::timeout(
        Duration::from_secs(5),
        ask_live(&http, Protocol::OpenAi, &live),
    )
    .await
    .expect("stops at once")
    .unwrap_err();
    assert!(matches!(e, AiError::Stopped(_)), "{e}");
    assert_eq!(*live.text.lock().unwrap(), "Hello");
    assert!(
        http.dropped.load(Ordering::SeqCst),
        "the open request was closed"
    );
}

#[tokio::test]
async fn a_server_that_ignores_stream_still_works() {
    let plain = json!({"choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "  Fine.  "}}]});
    let http = Scripted::new(vec![vec![plain.to_string()]]);
    let live = Collect::default();
    let a = ask_live(&http, Protocol::OpenAi, &live).await.unwrap();
    assert_eq!(a.text, "Fine.");
    assert_eq!(*live.text.lock().unwrap(), "Fine.");
}

#[tokio::test]
async fn errors_in_the_stream_and_error_statuses_are_reported() {
    let overloaded = sse(
        &[(
            Some("error"),
            json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}),
        )],
        1000,
    );
    let http = Scripted::new(vec![overloaded]);
    let e = ask_live(&http, Protocol::Anthropic, &Collect::default())
        .await
        .unwrap_err();
    assert!(
        matches!(&e, AiError::Http { status: 529, message } if message == "Overloaded"),
        "{e}"
    );

    let http = Scripted::default();
    http.scripts
        .lock()
        .unwrap()
        .push_back((401, vec![r#"{"error":{"message":"bad key"}}"#.into()]));
    let e = ask_live(&http, Protocol::OpenAi, &Collect::default())
        .await
        .unwrap_err();
    assert!(
        matches!(&e, AiError::Http { status: 401, message } if message == "bad key"),
        "{e}"
    );
}

#[test]
fn sse_events_across_pieces() {
    let mut s = stream::Sse::default();
    assert!(s.push(b": comment\r\nevent: a\r\nda").is_empty());
    let evs = s.push(b"ta: {\"x\":1}\r\n\r\ndata: one\ndata: two\n\ndata: tail");
    assert_eq!(
        evs,
        vec![
            ("a".to_string(), "{\"x\":1}".to_string()),
            (String::new(), "one\ntwo".to_string())
        ]
    );
    assert_eq!(s.finish(), Some((String::new(), "tail".to_string())));
}
