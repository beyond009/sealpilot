//! A read-only MCP server (Streamable HTTP, JSON responses) at `/mcp`, so outside agents such as
//! Claude (custom connectors, Claude Duet) or Grok can look at the user's trading history.
//!
//! Off by default. Access needs a token the user creates in the settings, sent as
//! `Authorization: Bearer <token>` (or, for clients that cannot set headers, in the path `/mcp/<token>`).
//! Only a hash of the token is stored. The tools are the same read-only ones the built-in chat uses:
//! figures only, never account labels, keys or channel settings, and nothing can place or change orders.

use crate::ai::features::{accounts_json, rules_json, tz_label, RULE_GLOSSARY};
use crate::ai::tools::{definitions, Data, Runner};
use crate::api::load_rules;
use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use sealpilot_ai::{Call, Tool, Tools};
use sealpilot_core::query::local_time;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct McpSettings {
    pub enabled: bool,
    /// SHA-256 of the token, hex. The token itself is shown once and never stored.
    pub token_hash: Option<String>,
    pub token_created_at: Option<i64>,
}

async fn load(s: &AppState) -> McpSettings {
    let v: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'mcp'")
        .fetch_optional(&s.db)
        .await
        .ok()
        .flatten();
    v.and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

async fn store(s: &AppState, m: &McpSettings) -> Result<(), ApiError> {
    sqlx::query("INSERT INTO settings (key, value) VALUES ('mcp', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(serde_json::to_string(m).map_err(|_| ApiError::internal())?)
        .execute(&s.db)
        .await?;
    Ok(())
}

fn hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Constant-time comparison of two hex hashes.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

// ---------- settings endpoints ----------

async fn view(s: &AppState) -> Value {
    let m = load(s).await;
    let usage: Option<(i64, Option<i64>)> =
        sqlx::query_as("SELECT COUNT(*), MAX(ts) FROM ai_usage WHERE feature = 'mcp' AND ts >= ?")
            .bind(now_ms() - 30 * 86_400_000)
            .fetch_optional(&s.db)
            .await
            .ok()
            .flatten();
    let (calls, last) = usage.unwrap_or((0, None));
    json!({
        "enabled": m.enabled,
        "token_set": m.token_hash.is_some(),
        "token_created_at": m.token_created_at,
        "calls_30_days": calls,
        "last_used_at": last,
    })
}

pub async fn get_settings(_: Authed, State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(view(&s).await)
}

#[derive(Deserialize)]
pub struct Patch {
    enabled: bool,
}

pub async fn put_settings(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<Patch>,
) -> Result<Json<Value>, ApiError> {
    let mut m = load(&s).await;
    m.enabled = b.enabled;
    store(&s, &m).await?;
    Ok(Json(view(&s).await))
}

/// Create a new token (replacing any old one). The response is the only time it is shown.
pub async fn new_token(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let token = format!("spm_{}", crate::auth::random_token());
    let mut m = load(&s).await;
    m.token_hash = Some(hash(&token));
    m.token_created_at = Some(now_ms());
    store(&s, &m).await?;
    let mut v = view(&s).await;
    v["token"] = json!(token);
    Ok(Json(v))
}

pub async fn delete_token(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Result<Json<Value>, ApiError> {
    let mut m = load(&s).await;
    m.token_hash = None;
    m.token_created_at = None;
    store(&s, &m).await?;
    Ok(Json(view(&s).await))
}

// ---------- the MCP endpoint ----------

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn deny(status: StatusCode, message: &str) -> Response {
    let mut r = (status, Json(rpc_error(Value::Null, -32001, message))).into_response();
    if status == StatusCode::UNAUTHORIZED {
        r.headers_mut().insert(
            axum::http::header::WWW_AUTHENTICATE,
            axum::http::HeaderValue::from_static("Bearer"),
        );
    }
    r
}

/// Check the switch, the token and the Origin header. `path_token` is the `/mcp/<token>` form.
async fn admit(
    s: &AppState,
    headers: &HeaderMap,
    path_token: Option<&str>,
) -> Result<(), Response> {
    // Browsers send Origin; agents calling from their servers do not. Refusing browser requests
    // keeps web pages (DNS rebinding) away from the endpoint.
    if headers.contains_key(axum::http::header::ORIGIN) {
        return Err(deny(
            StatusCode::FORBIDDEN,
            "browser requests are not accepted",
        ));
    }
    let m = load(s).await;
    if !m.enabled {
        return Err(deny(
            StatusCode::NOT_FOUND,
            "the MCP connector is turned off in SealPilot",
        ));
    }
    let Some(want) = m.token_hash else {
        return Err(deny(
            StatusCode::UNAUTHORIZED,
            "no access token has been created in SealPilot",
        ));
    };
    let given = path_token.map(str::to_string).or_else(|| {
        headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| {
                v.strip_prefix("Bearer ")
                    .or_else(|| v.strip_prefix("bearer "))
            })
            .map(|t| t.trim().to_string())
    });
    match given {
        Some(t) if same(&hash(&t), &want) => Ok(()),
        _ => Err(deny(
            StatusCode::UNAUTHORIZED,
            "missing or wrong access token",
        )),
    }
}

pub async fn post(State(s): State<Arc<AppState>>, headers: HeaderMap, body: String) -> Response {
    handle(&s, &headers, None, &body).await
}

pub async fn post_with_token(
    State(s): State<Arc<AppState>>,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: String,
) -> Response {
    handle(&s, &headers, Some(&token), &body).await
}

/// No server-to-client stream is offered.
pub async fn get() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(axum::http::header::ALLOW, "POST")],
    )
        .into_response()
}

async fn handle(s: &AppState, headers: &HeaderMap, token: Option<&str>, body: &str) -> Response {
    if let Err(r) = admit(s, headers, token).await {
        return r;
    }
    let msg: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(rpc_error(Value::Null, -32700, "parse error")),
            )
                .into_response()
        }
    };
    // A batch (older protocol versions): answer each request in it.
    if let Value::Array(items) = msg {
        let mut out = Vec::new();
        for m in items {
            if let Some(r) = one(s, m).await {
                out.push(r);
            }
        }
        return if out.is_empty() {
            StatusCode::ACCEPTED.into_response()
        } else {
            Json(Value::Array(out)).into_response()
        };
    }
    match one(s, msg).await {
        Some(r) => Json(r).into_response(),
        // Notifications and responses get no body.
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// Answer one JSON-RPC message; None for notifications.
async fn one(s: &AppState, m: Value) -> Option<Value> {
    let id = m.get("id").cloned()?;
    let method = m.get("method").and_then(Value::as_str).unwrap_or("");
    let params = m.get("params").cloned().unwrap_or(json!({}));
    let result = match method {
        "initialize" => {
            let asked = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(VERSIONS[0]);
            let version = if VERSIONS.contains(&asked) {
                asked
            } else {
                VERSIONS[0]
            };
            Ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "sealpilot", "title": "SealPilot", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "SealPilot holds the user's own crypto futures trading history (read-only): closed trades with \
                    rule breaks, fills, live alerts and open positions. Call `overview` first for the accounts, time zone, data \
                    range and the user's rules. Results are in USD; net is after fees and funding. Never give price predictions.",
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools().iter().map(tool_json).collect::<Vec<_>>()})),
        "tools/call" => Ok(call(s, &params).await),
        "resources/list" => Ok(json!({"resources": []})),
        "prompts/list" => Ok(json!({"prompts": []})),
        _ => Err((-32601, format!("method not found: {method}"))),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err((code, msg)) => rpc_error(id, code, &msg),
    })
}

fn tools() -> Vec<Tool> {
    let mut t = vec![Tool {
        name: "overview".into(),
        description: "Start here: the accounts (by id and exchange), time zone, how many closed trades are on record and \
            over which dates, the user's trading rules and what each rule name means, and the current time."
            .into(),
        schema: json!({"type": "object", "properties": {}, "required": []}),
    }];
    t.extend(definitions());
    t
}

fn tool_json(t: &Tool) -> Value {
    json!({
        "name": t.name,
        "description": t.description,
        "inputSchema": t.schema,
        "annotations": {"readOnlyHint": true, "openWorldHint": false},
    })
}

async fn call(s: &AppState, params: &Value) -> Value {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    let r = run(s, &name, args).await;
    // Counted for the settings page ("used N times, last at …"); no tokens are involved.
    let _ = sqlx::query("INSERT INTO ai_usage (ts, feature, model, input_tokens, output_tokens) VALUES (?, 'mcp', ?, 0, 0)")
        .bind(now_ms())
        .bind(&name)
        .execute(&s.db)
        .await;
    match r {
        Ok(text) => json!({"content": [{"type": "text", "text": text}], "isError": false}),
        Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
    }
}

async fn run(s: &AppState, name: &str, args: Value) -> Result<String, String> {
    let rules = load_rules(s)
        .await
        .map_err(|_| "cannot read the rules".to_string())?;
    let data = Data::load(s, rules.clone())
        .await
        .map_err(|e| e.to_string())?;
    if name == "overview" {
        let tz = data.tz;
        let first = data.trips.iter().map(|(_, t)| t.closed_ms).min();
        let last = data.trips.iter().map(|(_, t)| t.closed_ms).max();
        return Ok(json!({
            "now": local_time(now_ms(), tz),
            "time_zone": tz_label(&rules, tz),
            "closed_trades": data.trips.len(),
            "first_close": first.map(|t| local_time(t, tz)),
            "last_close": last.map(|t| local_time(t, tz)),
            "accounts": accounts_json(s).await,
            "rules": rules_json(&rules),
            "rule_names": RULE_GLOSSARY,
            "currency": "USD",
        })
        .to_string());
    }
    if !tools().iter().any(|t| t.name == name) {
        return Err(format!("unknown tool {name}"));
    }
    let call = Call {
        id: String::new(),
        name: name.to_string(),
        args,
    };
    Runner { s, data: &data }.run(&call).await
}
