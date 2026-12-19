//! The chat's NDJSON stream end to end through the kernel: a feature plugin's chat goes through the LLM gateway
//! (privacy filter, key placement) to the OpenAI-compatible provider, and the kernel's fake transport answers
//! with server-sent events in timed pieces. Checks the lookups with their counts, the text as it arrives, a
//! closed page closing the model request, and that neither labels nor the key leak.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use sealpilot_ai::Protocol;
use sealpilot_ai_kit::chat::{self, Role, Turn};
use sealpilot_ai_kit::provider::ProtocolProvider;
use sealpilot_ai_kit::Data;
use sealpilot_core::{Dir, Trip};
use sealpilot_kernel::testing::{manifest_toml, test_kernel, FnPlugin, Reply, TestKernel};
use sealpilot_kernel::{
    Ctx, LlmConnection, LlmFeature, LlmKey, LlmPolicy, LlmProvider, LlmRoute, LlmUsage, Plugin,
    Result, SecretRef,
};
use serde_json::{json, Value};

const HOST: &str = "models.example.com";
const KEY: &str = "sk-SECRET-123";

#[derive(Default)]
struct Policy {
    recorded: Mutex<Vec<usize>>,
}

#[async_trait]
impl LlmPolicy for Policy {
    async fn route(&self, _plugin: &str) -> std::result::Result<LlmRoute, String> {
        Ok(LlmRoute {
            provider: "openai-compat".into(),
            conn: LlmConnection {
                protocol: "openai".into(),
                base_url: format!("https://{HOST}/v1"),
                model: "m".into(),
                max_tokens: 0,
                timeout: Duration::from_secs(60),
                key: LlmKey::stored(SecretRef::llm("default")),
            },
            daily_left: None,
        })
    }
    async fn record(&self, _plugin: &str, _model: &str, usage: &[LlmUsage]) {
        self.recorded.lock().unwrap().push(usage.len());
    }
    async fn feature(&self, _plugin: &str) -> LlmFeature {
        LlmFeature {
            on: true,
            ai_on: true,
            model: "m".into(),
            settings: json!({}),
        }
    }
    async fn set_feature(&self, plugin: &str, _on: bool, _settings: Value) -> Result<LlmFeature> {
        Ok(self.feature(plugin).await)
    }
}

fn provider() -> Box<dyn Plugin> {
    let extra =
        "[permissions]\nsecrets = [\"llm\"]\n[provides]\nservices = [\"llm:openai-compat\"]";
    FnPlugin::new(&manifest_toml("llm.openai-compat", extra), |ctx, _| {
        Box::pin(async move {
            let p: Arc<dyn LlmProvider> = Arc::new(ProtocolProvider(Protocol::OpenAi));
            ctx.provide::<dyn LlmProvider>("openai-compat", p)?;
            Ok(())
        })
    })
}

fn asker(slot: Arc<Mutex<Option<Ctx>>>) -> Box<dyn Plugin> {
    let extra = "[permissions]\nllm = { use = true, purpose = { en = \"answer questions\" } }";
    FnPlugin::new(&manifest_toml("ai.asker", extra), move |ctx, _| {
        let slot = slot.clone();
        Box::pin(async move {
            *slot.lock().unwrap() = Some(ctx);
            Ok(())
        })
    })
}

async fn setup() -> (TestKernel, Ctx, Arc<Policy>) {
    let slot = Arc::new(Mutex::new(None));
    let policy = Arc::new(Policy::default());
    let tk = test_kernel()
        .plugin(provider())
        .plugin(asker(slot.clone()))
        .llm_policy(policy.clone())
        .labels(&["MY-LABEL"])
        .start()
        .await
        .unwrap();
    for id in ["llm.openai-compat", "ai.asker"] {
        tk.enable(id).await.unwrap();
    }
    tk.resolver.set(HOST, &["93.184.216.34"]);
    tk.secrets.insert("llm/default", KEY.as_bytes());
    let ctx = slot.lock().unwrap().clone().unwrap();
    (tk, ctx, policy)
}

fn trip(key: &str, dir: Dir, net: f64) -> Trip {
    Trip {
        key: key.into(),
        inst: "BTC-USDT-SWAP".into(),
        base: "BTC".into(),
        dir,
        opened_ms: 1_700_000_000_000,
        closed_ms: 1_700_000_600_000,
        entry_px: 100.0,
        exit_px: 96.0,
        max_qty: 10.0,
        notional: 1000.0,
        gross: net,
        fee: 0.0,
        funding: 0.0,
        net,
        liquidated: false,
        carried: false,
        leverage: Some(10.0),
        facts: None,
    }
}

fn data() -> Data {
    Data {
        trips: vec![
            (1, trip("a", Dir::Long, -40.0)),
            (1, trip("b", Dir::Long, 25.0)),
            (1, trip("c", Dir::Short, -5.0)),
        ],
        tags: vec![vec![]; 3],
        notes: vec![None, None, None],
        tz: 0,
    }
}

/// OpenAI stream events as SSE text.
fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|e| format!("data: {e}\n\n"))
        .collect::<String>()
        + "data: [DONE]\n\n"
}

fn content(s: &str) -> Value {
    json!({"choices": [{"index": 0, "delta": {"content": s}}]})
}

/// Pieces of `text`, cut at the given byte offsets, each after `wait`.
fn cut(text: &str, at: &[usize], wait: Duration) -> Vec<(Duration, String)> {
    let mut out = Vec::new();
    let mut last = 0;
    for &i in at.iter().chain([text.len()].iter()) {
        out.push((wait, text[last..i].to_string()));
        last = i;
    }
    out
}

fn tool_call_reply() -> Reply {
    let body = sse(&[
        json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "id": "c1", "type": "function",
            "function": {"name": "trade_stats", "arguments": "{\"group_by\":"}}]}}]}),
        json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "function": {"arguments": "\"direction\"}"}}]}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}], "usage": {"prompt_tokens": 100, "completion_tokens": 10}}),
    ]);
    Reply {
        chunks: Some(cut(&body, &[40, 90], Duration::from_millis(5))),
        ..Reply::default()
    }
}

fn question(q: &str) -> Vec<Turn> {
    vec![Turn {
        role: Role::User,
        content: q.into(),
    }]
}

async fn events(res: axum::response::Response) -> Vec<Value> {
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[tokio::test]
async fn lookups_counts_and_text_stream_without_labels_or_the_key() {
    let (tk, ctx, policy) = setup().await;
    // The model's answer echoes the key, cut in the middle of it, the pieces arriving one by one.
    let answer = sse(&[
        content("BTC longs "),
        content(&format!("netted -15. (Your key {KEY} was")),
        content(" never needed.)"),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 120, "completion_tokens": 8}}),
    ]);
    let k = answer.find("sk-SEC").unwrap() + 6;
    tk.transport.queue(
        HOST,
        vec![
            tool_call_reply(),
            Reply {
                chunks: Some(cut(&answer, &[30, k, k + 40], Duration::from_millis(10))),
                ..Reply::default()
            },
        ],
    );
    let res = chat::stream(
        ctx,
        data(),
        None,
        "You are a test.".into(),
        question("How did MY-LABEL's BTC longs do?"),
    );
    let ev = events(res).await;
    let kinds: Vec<&str> = ev.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(kinds[..2], ["tool", "tool_done"], "{ev:?}");
    assert_eq!(ev[1]["name"], "trade_stats");
    assert_eq!(ev[1]["count"], 2, "two groups: long and short");
    assert!(kinds[2..kinds.len() - 1].iter().all(|k| *k == "delta"));
    assert!(
        kinds.iter().filter(|k| **k == "delta").count() >= 3,
        "{kinds:?}"
    );
    let last = ev.last().unwrap();
    assert_eq!(last["type"], "answer");
    let text = last["answer"]["text"].as_str().unwrap();
    assert_eq!(
        text,
        "BTC longs netted -15. (Your key [key] was never needed.)"
    );
    let streamed: String = ev
        .iter()
        .filter(|e| e["type"] == "delta")
        .map(|e| e["text"].as_str().unwrap())
        .collect();
    assert_eq!(streamed, text, "the pieces add up to the answer");
    let all = serde_json::to_string(&ev).unwrap();
    assert!(
        !all.contains("sk-SEC"),
        "no part of the key reaches the page: {all}"
    );

    let sent = tk.transport.sent_to(HOST);
    assert_eq!(sent.len(), 2);
    for s in &sent {
        let body = String::from_utf8_lossy(&s.body);
        assert!(
            !body.contains("MY-LABEL"),
            "labels never reach the model: {body}"
        );
        assert_eq!(s.header("authorization"), Some("Bearer sk-SECRET-123"));
        assert_eq!(s.json()["stream"], true);
    }
    assert!(String::from_utf8_lossy(&sent[0].body).contains("[account]"));
    assert_eq!(tk.transport.closed_early(), 0);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        *policy.recorded.lock().unwrap(),
        vec![2],
        "both requests are counted"
    );
}

#[tokio::test]
async fn closing_the_page_closes_the_model_request() {
    let (tk, ctx, _policy) = setup().await;
    let first = sse(&[content("Looking at your BTC trades")]);
    tk.transport.queue(
        HOST,
        vec![
            tool_call_reply(),
            Reply {
                chunks: Some(vec![
                    (Duration::ZERO, first),
                    (Duration::from_secs(600), sse(&[content(" … never sent")])),
                ]),
                ..Reply::default()
            },
        ],
    );
    let res = chat::stream(
        ctx,
        data(),
        None,
        "You are a test.".into(),
        question("BTC?"),
    );
    let mut body = res.into_body().into_data_stream();
    let mut seen = String::new();
    while !seen.contains("\"delta\"") {
        let piece = tokio::time::timeout(Duration::from_secs(5), body.next())
            .await
            .expect("the first words arrive")
            .expect("more")
            .unwrap();
        seen.push_str(&String::from_utf8_lossy(&piece));
    }
    assert!(seen.contains("tool_done"), "{seen}");
    assert!(seen.contains("Looking at your BTC trades"), "{seen}");
    // The reader leaves mid-answer.
    drop(body);
    let closed = async {
        while tk.transport.closed_early() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), closed)
        .await
        .expect("the open model request is closed at once, not after its 10 minutes");
    assert_eq!(tk.transport.sent_to(HOST).len(), 2, "nothing more is asked");
}

#[tokio::test]
async fn the_plain_answer_path_does_not_stream() {
    let (tk, ctx, _policy) = setup().await;
    tk.transport.reply(
        HOST,
        Reply {
            body: json!({"choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "Fine."}}]})
                .to_string(),
            ..Reply::default()
        },
    );
    let a = chat::run(&ctx, &data(), None, "s".into(), &question("q"), None)
        .await
        .unwrap();
    assert_eq!(a.text, "Fine.");
    let sent = tk.transport.sent_to(HOST);
    assert!(
        sent[0].json().get("stream").is_none(),
        "only the page's chat streams"
    );
}
