//! Each protocol against a local stand-in server: one tool call, then the answer.

use super::*;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::post as route_post;
use axum::{Json, Router};
use serde_json::json;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Seen {
    bodies: Vec<Value>,
    headers: Vec<HeaderMap>,
}

type Shared = Arc<Mutex<Seen>>;

/// First request: answer with `first`; later ones with `second`.
async fn serve(path: &'static str, first: Value, second: Value) -> (String, Shared) {
    let seen: Shared = Default::default();
    let app = Router::new()
        .route(
            path,
            route_post(
                |State((seen, first, second)): State<(Shared, Value, Value)>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let mut s = seen.lock().unwrap();
                    s.bodies.push(body);
                    s.headers.push(headers);
                    Json(if s.bodies.len() == 1 { first } else { second })
                },
            ),
        )
        .with_state((seen.clone(), first, second));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}"), seen)
}

struct Echo;

#[async_trait::async_trait]
impl Tools for Echo {
    async fn run(&self, call: &Call) -> Result<String, String> {
        match call.name.as_str() {
            "summary" => Ok(format!(
                "net for {} is -42",
                call.args["inst"].as_str().unwrap_or("?")
            )),
            _ => Err("no such tool".into()),
        }
    }
}

fn tools() -> Vec<Tool> {
    vec![Tool {
        name: "summary".into(),
        description: "Results for one instrument".into(),
        schema: json!({"type": "object", "properties": {"inst": {"type": "string"}}, "required": ["inst"]}),
    }]
}

fn direct() -> Direct {
    Direct {
        client: reqwest::Client::new(),
        api_key: "KEY-123".into(),
    }
}

fn cfg(protocol: Protocol, base: &str) -> Config {
    Config {
        protocol,
        base_url: format!("{base}/"),
        model: "m1".into(),
        max_tokens: 0,
        timeout: Duration::from_secs(5),
    }
}

async fn run(c: &Config) -> Answer {
    let used = Mutex::new(Usage::default());
    let meter = |u: Usage| *used.lock().unwrap() += u;
    let ans = ask(
        &direct(),
        c,
        "You are a test.",
        &[Turn {
            role: Role::User,
            content: "How did BTC do?".into(),
        }],
        &tools(),
        &Echo,
        5,
        &|| Ok(()),
        &meter,
    )
    .await
    .unwrap();
    assert_eq!(*used.lock().unwrap(), ans.usage);
    ans
}

#[tokio::test]
async fn openai_tool_round_trip() {
    let (base, seen) = serve(
        "/chat/completions",
        json!({"choices": [{"finish_reason": "tool_calls", "message": {"role": "assistant", "content": null,
            "reasoning_content": "need data",
            "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "summary", "arguments": "{\"inst\":\"BTC\"}"}}]}}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 5}}),
        json!({"choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "<think>x</think>BTC lost 42."}}],
            "usage": {"prompt_tokens": 20, "completion_tokens": 7}}),
    )
    .await;
    let ans = run(&cfg(Protocol::OpenAi, &base)).await;
    assert_eq!(ans.text, "BTC lost 42.");
    assert_eq!(ans.tools_used, vec!["summary"]);
    assert_eq!(
        ans.usage,
        Usage {
            input: 30,
            output: 12
        }
    );
    let s = seen.lock().unwrap();
    assert_eq!(s.headers[0]["authorization"], "Bearer KEY-123");
    let msgs = s.bodies[1]["messages"].as_array().unwrap();
    assert_eq!(msgs[0]["role"], "system");
    assert_eq!(
        msgs[2]["reasoning_content"], "need data",
        "reasoning goes back"
    );
    assert_eq!(
        msgs[3],
        json!({"role": "tool", "tool_call_id": "c1", "content": "net for BTC is -42"})
    );
    assert_eq!(s.bodies[0]["tools"][0]["function"]["name"], "summary");
    assert!(s.bodies[0].get("max_tokens").is_none());
}

#[tokio::test]
async fn anthropic_tool_round_trip_keeps_thinking() {
    let thinking = json!({"type": "thinking", "thinking": "", "signature": "sig"});
    let (base, seen) = serve(
        "/v1/messages",
        json!({"content": [thinking, {"type": "tool_use", "id": "tu1", "name": "summary", "input": {"inst": "ETH"}}],
            "stop_reason": "tool_use", "usage": {"input_tokens": 3, "output_tokens": 4}}),
        json!({"content": [{"type": "text", "text": "ETH lost 42."}], "stop_reason": "end_turn",
            "usage": {"input_tokens": 5, "output_tokens": 6, "cache_read_input_tokens": 1}}),
    )
    .await;
    let ans = run(&cfg(Protocol::Anthropic, &base)).await;
    assert_eq!(ans.text, "ETH lost 42.");
    assert_eq!(
        ans.usage,
        Usage {
            input: 9,
            output: 10
        }
    );
    let s = seen.lock().unwrap();
    assert_eq!(s.headers[0]["x-api-key"], "KEY-123");
    assert_eq!(s.headers[0]["anthropic-version"], "2023-06-01");
    assert_eq!(s.bodies[0]["max_tokens"], 8192);
    assert_eq!(s.bodies[0]["system"], "You are a test.");
    let msgs = s.bodies[1]["messages"].as_array().unwrap();
    assert_eq!(
        msgs[1]["content"][0], thinking,
        "thinking block returned unchanged"
    );
    assert_eq!(
        msgs[2]["content"][0],
        json!({"type": "tool_result", "tool_use_id": "tu1", "content": "net for ETH is -42", "is_error": false})
    );
}

#[tokio::test]
async fn gemini_tool_round_trip_keeps_signature() {
    let (base, seen) = serve(
        "/models/m1:generateContent",
        json!({"candidates": [{"content": {"role": "model", "parts": [
            {"functionCall": {"name": "summary", "args": {"inst": "SOL"}}, "thoughtSignature": "abc"}]},
            "finishReason": "STOP"}], "usageMetadata": {"promptTokenCount": 2, "candidatesTokenCount": 1}}),
        json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "SOL lost 42."}]}, "finishReason": "STOP"}],
            "usageMetadata": {"promptTokenCount": 4, "candidatesTokenCount": 3, "thoughtsTokenCount": 2}}),
    )
    .await;
    let ans = run(&cfg(Protocol::Gemini, &base)).await;
    assert_eq!(ans.text, "SOL lost 42.");
    assert_eq!(
        ans.usage,
        Usage {
            input: 6,
            output: 6
        }
    );
    let s = seen.lock().unwrap();
    assert_eq!(s.headers[0]["x-goog-api-key"], "KEY-123");
    let c = s.bodies[1]["contents"].as_array().unwrap();
    assert_eq!(c[1]["parts"][0]["thoughtSignature"], "abc");
    assert_eq!(
        c[2]["parts"][0],
        json!({"functionResponse": {"name": "summary", "response": {"result": "net for SOL is -42"}}})
    );
    assert_eq!(
        s.bodies[0]["tools"][0]["functionDeclarations"][0]["name"],
        "summary"
    );
}

#[tokio::test]
async fn errors_carry_the_service_message_and_no_key() {
    let app = Router::new().route(
        "/chat/completions",
        route_post(|| async {
            (
                axum::http::StatusCode::UNAUTHORIZED,
                Json(json!({"error": {"message": "Incorrect API key provided"}})),
            )
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let c = cfg(Protocol::OpenAi, &format!("http://{addr}"));
    let e = complete(&direct(), &c, "s", "p", &|| Ok(()), &|_| {})
        .await
        .unwrap_err();
    let text = e.to_string();
    assert!(
        text.contains("401") && text.contains("Incorrect API key"),
        "{text}"
    );
    assert!(!text.contains("KEY-123"));
    assert!(!format!("{c:?}").contains("KEY-123"));
}

#[tokio::test]
async fn gate_stops_before_any_request() {
    let c = cfg(Protocol::OpenAi, "http://127.0.0.1:9");
    let e = complete(
        &direct(),
        &c,
        "s",
        "p",
        &|| Err("limit reached".into()),
        &|_| {},
    )
    .await
    .unwrap_err();
    assert_eq!(e.to_string(), "limit reached");
}

#[test]
fn openai_parse_variants() {
    // Arguments as an object, no id: an id is made up and kept in the assistant message.
    let v = json!({"choices": [{"finish_reason": "tool_calls", "message": {"content": "",
        "tool_calls": [{"function": {"name": "summary", "arguments": {"inst": "X"}}}]}}]});
    let (step, msg) = openai::parse(&v).unwrap();
    assert_eq!(step.calls[0].id, "call_0");
    assert_eq!(step.calls[0].args, json!({"inst": "X"}));
    assert_eq!(msg["tool_calls"][0]["id"], "call_0");
    assert_eq!(
        msg["tool_calls"][0]["function"]["arguments"],
        "{\"inst\":\"X\"}"
    );
    let v = json!({"choices": [{"finish_reason": "length", "message": {"content": "partial"}}]});
    assert_eq!(openai::parse(&v).unwrap().0.stop, Stop::Length);
}

#[tokio::test]
async fn model_lists() {
    let app = Router::new()
        .route("/models", axum::routing::get(|| async {
            Json(json!({"data": [{"id": "b-model"}, {"id": "a-model"}],
                "models": [{"name": "models/gemini-x", "supportedGenerationMethods": ["generateContent"]},
                           {"name": "models/embed", "supportedGenerationMethods": ["embedContent"]}]}))
        }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let base = format!("http://{addr}");
    let ids = list_models(&direct(), &cfg(Protocol::OpenAi, &base))
        .await
        .unwrap();
    assert_eq!(ids, ["a-model", "b-model"]);
    let ids = list_models(&direct(), &cfg(Protocol::Gemini, &base))
        .await
        .unwrap();
    assert_eq!(
        ids,
        ["a-model", "b-model"],
        "data wins when both are present"
    );
}

#[test]
fn prompt_caching_only_on_anthropic() {
    assert!(crate::anthropic::caches("https://api.anthropic.com"));
    assert!(crate::anthropic::caches("https://API.anthropic.com/v1"));
    assert!(!crate::anthropic::caches(
        "https://api.moonshot.cn/anthropic"
    ));
    assert!(!crate::anthropic::caches("http://127.0.0.1:9/"));
}
