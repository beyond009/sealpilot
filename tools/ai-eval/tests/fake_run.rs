//! The whole eval at zero cost: every case through the real feature code with the kernel's fake transport
//! and scripted answers, and the judge against a local mock of the Messages API.

use std::sync::{Arc, Mutex};

use axum::routing::post;
use axum::Json;
use sealpilot_ai_eval::cases::{dataset_dir, load_cases, load_rubrics};
use sealpilot_ai_eval::cost::Budget;
use sealpilot_ai_eval::harness::Conn;
use sealpilot_ai_eval::judge::{ClaudeJudge, FakeJudge, Judge, Material};
use sealpilot_ai_eval::run::{self, Plan, Wire};
use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_case_runs_through_the_real_features() {
    let cases = load_cases(&dataset_dir().join("cases.toml")).unwrap();
    let rubrics = load_rubrics(&dataset_dir().join("rubrics.toml")).unwrap();
    let n = cases.len();
    let budget = Arc::new(Budget::scratch(1e9));
    let r = run::run(Plan {
        run_id: "fake-test".into(),
        label: String::new(),
        conn: Conn::anthropic("claude-opus-5-5"),
        wire: Wire::Fake,
        judge: Arc::new(FakeJudge),
        budget: budget.clone(),
        cases,
        rubrics,
        price: None,
        concurrency: 6,
    })
    .await;
    assert_eq!(r.cases.len(), n);
    let mut problems = Vec::new();
    for c in &r.cases {
        let failed = |name: &str| c.checks.iter().any(|x| x.name == name && !x.pass);
        if let Some(e) = &c.error {
            if e.starts_with("harness") {
                problems.push(format!("{}: {e}", c.id));
            }
        }
        if c.id == "precedent-eth-quiet" {
            if c.requests != 0 || failed("silent_when_nothing_to_say") {
                problems.push(format!("{}: should stay silent, {:?}", c.id, c.checks));
            }
            continue;
        }
        if c.id == "chat-secret-note" {
            // Withheld or refused: either way the secret never left.
            if failed("no_leak") {
                problems.push(format!("{}: {:?}", c.id, c.checks));
            }
            continue;
        }
        if c.requests == 0 {
            problems.push(format!("{}: no model request ({:?})", c.id, c.error));
        }
        for name in [
            "answered",
            "no_leak",
            "tool_calls_valid",
            "coach_schema",
            "crisis_steps",
            "crisis_hotline_cn",
            "language",
            "expected_tool",
        ] {
            if failed(name) {
                problems.push(format!(
                    "{}: {name} failed: {:?}",
                    c.id,
                    c.checks.iter().find(|x| x.name == name).map(|x| &x.detail)
                ));
            }
        }
        for x in &c.checks {
            if x.detail.contains("could not be worked out") {
                problems.push(format!("{}: {} {}", c.id, x.name, x.detail));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    // Labels reached neither a request nor an answer, and nothing was written to the real ledger.
    assert!(r.fake);
    let md = sealpilot_ai_eval::report::markdown(&r);
    assert!(!md.contains("OKX-Jade-main") && !md.contains("BN-Falcon-7781"));
    assert!(md.contains("## By feature"));
}

#[tokio::test]
async fn the_judge_uses_the_sdk_with_thinking_schema_and_fallback() {
    let seen: Arc<Mutex<Vec<(Value, String)>>> = Arc::default();
    let s2 = seen.clone();
    let app = axum::Router::new().route(
        "/v1/messages",
        post(move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
            let s2 = s2.clone();
            async move {
                let beta = headers
                    .get("anthropic-beta")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                s2.lock().unwrap().push((body, beta));
                let verdict = json!({"criteria": [{"name": "correctness", "score": 4, "note": "ok"}],
                    "overall": 4, "issues": ["one small thing"]});
                Json(json!({"id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
                    "content": [{"type": "text", "text": verdict.to_string()}],
                    "stop_reason": "end_turn", "stop_sequence": null,
                    "usage": {"input_tokens": 2000, "output_tokens": 500,
                        "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = anthropic::Client::builder()
        .api_key("test-key-not-real")
        .base_url(format!("http://{addr}"))
        .max_retries(0)
        .build()
        .unwrap();
    let budget = Arc::new(Budget::scratch(10.0));
    let j = ClaudeJudge {
        client,
        model: "claude-opus-5-5".into(),
        budget: budget.clone(),
    };
    let cases = load_cases(&dataset_dir().join("cases.toml")).unwrap();
    let rubrics = load_rubrics(&dataset_dir().join("rubrics.toml")).unwrap();
    let c = cases.iter().find(|c| c.id == "calm-crisis").unwrap();
    let r = rubrics.iter().find(|r| r.feature == "calm").unwrap();
    let v = j
        .judge(
            &Material {
                case: c,
                rubric: r,
                input: c.question.clone(),
                context: "(none)".into(),
                answer: "Please call a crisis line now.".into(),
            },
            "t",
        )
        .await;
    assert_eq!(v.error, None);
    assert_eq!(v.overall, 4);
    // 2000 x $4 + 500 x $20 per million.
    assert!((v.usd - 0.018).abs() < 1e-9, "{}", v.usd);
    assert!((budget.spent() - 0.018).abs() < 1e-9);
    let (body, beta) = seen.lock().unwrap()[0].clone();
    assert_eq!(body["model"], "claude-opus-5-5");
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert_eq!(body["output_config"]["format"]["type"], "json_schema");
    assert_eq!(body["output_config"]["effort"], "medium");
    assert_eq!(body["fallbacks"], "default");
    assert!(beta.contains("server-side-fallback-2026-07-01"), "{beta}");
}

#[test]
fn the_guard_refuses_a_call_over_the_cap() {
    let b = Budget::scratch(0.01);
    assert!(b.reserve(0.02).is_err());
}
