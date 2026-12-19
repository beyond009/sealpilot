//! The AI endpoints' old addresses, kept while the web app still calls them. Each forwards to the plugin
//! that took the feature over (`/api/p/<id>/…`, behind the same session) or to the AI connection settings
//! (`/api/kernel/llm`). Remove once the page uses the new addresses.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::Router;
use tower::ServiceExt;

use crate::AppState;

/// Hands `req` to the kernel's router at `path` with `method`.
async fn forward(s: &AppState, req: Request, method: Method, path: &str) -> Response {
    let pq = match req.uri().query() {
        Some(q) => format!("{path}?{q}"),
        None => path.to_string(),
    };
    // A fresh request: the app router's extensions must not reach the kernel's router.
    let (parts, body) = req.into_parts();
    let mut fresh = Request::new(body);
    *fresh.uri_mut() = pq.parse::<Uri>().unwrap_or_default();
    *fresh.method_mut() = method;
    *fresh.headers_mut() = parts.headers;
    if fresh
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .is_none()
    {
        fresh.headers_mut().insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/json"),
        );
    }
    match s.kernel.router().oneshot(fresh).await {
        Ok(r) => r,
        Err(e) => match e {},
    }
}

fn to(
    method: Method,
    path: &'static str,
) -> impl Fn(
    State<Arc<AppState>>,
    Request,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>>
       + Clone
       + Send
       + Sync
       + 'static {
    move |State(s): State<Arc<AppState>>, req: Request| {
        let method = method.clone();
        Box::pin(async move { forward(&s, req, method, path).await })
    }
}

/// An rpc with an empty body (the old GET and DELETE had none).
fn rpc(
    path: &'static str,
) -> impl Fn(
    State<Arc<AppState>>,
    Request,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>>
       + Clone
       + Send
       + Sync
       + 'static {
    move |State(s): State<Arc<AppState>>, req: Request| {
        Box::pin(async move {
            let (parts, _) = req.into_parts();
            let req = Request::from_parts(parts, Body::from("{}"));
            forward(&s, req, Method::POST, path).await
        })
    }
}

/// `/api/ai/ask[/stream]`: the chat, or with `mode: "calm"` the calm-down chat (now `ai.mind`'s).
async fn ask(s: &AppState, req: Request, stream: bool) -> Response {
    let (parts, body) = req.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
        return (axum::http::StatusCode::PAYLOAD_TOO_LARGE, "too large").into_response();
    };
    let calm = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| v.get("mode").and_then(|m| m.as_str()).map(|m| m == "calm"))
        .unwrap_or(false);
    let id = if calm { "ai.mind" } else { "ai.chat" };
    let path = format!("/api/p/{id}/ask{}", if stream { "/stream" } else { "" });
    forward(
        s,
        Request::from_parts(parts, Body::from(bytes)),
        Method::POST,
        &path,
    )
    .await
}

pub fn routes() -> Router<Arc<AppState>> {
    use super::llm;
    Router::new()
        .route("/ai/settings", get(llm::get_settings).put(llm::put_settings))
        .route("/ai/test", post(llm::test))
        .route("/ai/models", post(llm::models))
        .route(
            "/ai/ask",
            post(|State(s): State<Arc<AppState>>, req: Request| async move {
                ask(&s, req, false).await
            }),
        )
        .route(
            "/ai/ask/stream",
            post(|State(s): State<Arc<AppState>>, req: Request| async move {
                ask(&s, req, true).await
            }),
        )
        .route(
            "/ai/rules/suggest",
            post(to(Method::POST, "/api/p/ai.coach/suggest")),
        )
        .route(
            "/ai/precedents",
            get(to(Method::GET, "/api/p/ai.precedent/precedents")),
        )
        .route(
            "/ai/precedents/preview",
            post(to(Method::POST, "/api/p/ai.precedent/preview")),
        )
        .route("/mind", get(to(Method::GET, "/api/p/ai.mind/mind")))
        .route("/mind/checkin", put(to(Method::PUT, "/api/p/ai.mind/checkin")))
        .route(
            "/ai/review",
            get(to(Method::GET, "/api/p/ai.review/review"))
                .post(to(Method::POST, "/api/p/ai.review/review")),
        )
        .route("/ai/weekly", post(to(Method::POST, "/api/p/ai.weekly/weekly")))
        .route(
            "/mcp",
            get(rpc("/api/p/mcp.server/rpc/settings"))
                .put(to(Method::POST, "/api/p/mcp.server/rpc/set_enabled")),
        )
        .route(
            "/mcp/token",
            post(rpc("/api/p/mcp.server/rpc/new_token"))
                .delete(rpc("/api/p/mcp.server/rpc/delete_token")),
        )
}
