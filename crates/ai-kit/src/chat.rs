//! A chat turn with tools, answered as newline-delimited JSON: `{"type":"tool",name,args}` while it works, then
//! `{"type":"answer",answer}` or `{"type":"error",error}`. Used by `ai.chat` (the analyst) and `ai.mind` (the
//! calm-down coach).

use axum::body::Body;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use sealpilot_kernel::events::LlmMessage;
use sealpilot_kernel::{CheckinStore, Ctx, LlmAnswer, LlmChat, LlmTools};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::mpsc;

use crate::tools::{definitions, Data, Runner};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

/// One earlier turn, as the browser keeps it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Turn {
    pub role: Role,
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct AskBody {
    pub messages: Vec<Turn>,
    #[serde(default)]
    pub lang: String,
    /// Kept for the old path: "calm" is `ai.mind`'s chat.
    #[serde(default)]
    pub mode: String,
}

impl AskBody {
    /// Why it cannot be asked, if anything.
    pub fn problem(&self) -> Option<&'static str> {
        if self.messages.is_empty() || self.messages.last().map(|m| m.role) != Some(Role::User) {
            return Some("the last message must be a question");
        }
        if self.messages.len() > 40
            || self
                .messages
                .iter()
                .any(|m| m.content.chars().count() > 8000)
        {
            return Some("the conversation is too long: start a new one");
        }
        None
    }
}

/// Passes tool calls through, telling the browser what is being looked up; a closed page stops the run.
struct Progress<'a> {
    inner: Runner<'a>,
    tx: Option<mpsc::UnboundedSender<Value>>,
}

#[async_trait::async_trait]
impl LlmTools for Progress<'_> {
    async fn run(&self, name: &str, args: &Value) -> Result<String, String> {
        if let Some(tx) = &self.tx {
            let _ = tx.send(json!({"type": "tool", "name": name, "args": args}));
        }
        self.inner.run(name, args).await
    }
    fn stopped(&self) -> bool {
        self.tx.as_ref().is_some_and(|t| t.is_closed())
    }
}

/// Runs one chat turn with the history tools (at most 10 model requests).
pub async fn run(
    ctx: &Ctx,
    data: &Data,
    checkins: Option<Arc<dyn CheckinStore>>,
    system: String,
    messages: &[Turn],
    tx: Option<mpsc::UnboundedSender<Value>>,
) -> anyhow::Result<LlmAnswer> {
    let mut msgs = vec![LlmMessage::system(system)];
    msgs.extend(messages.iter().map(|m| match m.role {
        Role::User => LlmMessage::user(m.content.clone()),
        Role::Assistant => LlmMessage::assistant(m.content.clone()),
    }));
    let progress = Progress {
        inner: Runner {
            ctx,
            data,
            checkins,
        },
        tx,
    };
    ctx.llm()
        .chat(
            LlmChat {
                messages: msgs,
                tools: definitions(),
                max_steps: 10,
            },
            &progress,
        )
        .await
}

/// The answer as JSON (`text`, `tools_used`, `usage`, `requests`, `truncated`), as the browser expects it.
pub fn answer_json(a: &LlmAnswer) -> Value {
    json!({"text": a.text, "tools_used": a.tools_used, "usage": a.usage, "requests": a.requests, "truncated": a.truncated})
}

/// Streams one chat turn as newline-delimited JSON. The work runs in the background; closing the page stops it
/// before the next model request.
pub fn stream(
    ctx: Ctx,
    data: Data,
    checkins: Option<Arc<dyn CheckinStore>>,
    system: String,
    messages: Vec<Turn>,
) -> Response {
    let (tx, rx) = mpsc::unbounded_channel::<Value>();
    let task_ctx = ctx.clone();
    ctx.spawn(async move {
        let last = match run(
            &task_ctx,
            &data,
            checkins,
            system,
            &messages,
            Some(tx.clone()),
        )
        .await
        {
            Ok(a) => json!({"type": "answer", "answer": answer_json(&a)}),
            Err(e) => json!({"type": "error", "error": crate::web::message(&e)}),
        };
        let _ = tx.send(last);
    });
    let lines = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|v| (Ok::<_, std::convert::Infallible>(format!("{v}\n")), rx))
    });
    (
        [
            (header::CONTENT_TYPE, "application/x-ndjson"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        Body::from_stream(lines),
    )
        .into_response()
}
