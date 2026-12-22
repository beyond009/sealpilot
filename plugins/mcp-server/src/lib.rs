//! `mcp.server`: a read-only MCP server (Streamable HTTP, JSON responses), so outside agents such as Claude
//! (custom connectors) or Grok can look at the owner's trading history.
//!
//! - The endpoint is the hook `/hook/mcp.server` (and `/hook/mcp.server/<token>` for clients that cannot set
//!   headers); the app's old `/mcp` and `/mcp/<token>` are aliases of it.
//! - Off by default. Access needs a token the owner creates in the settings, sent as
//!   `Authorization: Bearer <token>` or in the path. Only its SHA-256 is stored, in the app's `settings` row
//!   `mcp` (taken over in place, so existing tokens keep working). The hook is mounted without the kernel's
//!   hook token: this plugin checks its own and answers 401 with `WWW-Authenticate` as MCP clients expect.
//! - The tools are the built-in chat's read-only ones: figures only, never account labels (the kernel masks
//!   them in what this plugin reads), keys or channel settings, and nothing can place or change orders.
//! - The settings card goes through rpc: `settings`, `set_enabled`, `new_token`, `delete_token`.

use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use rand::TryRng;
use sealpilot_ai_kit::prompts::{accounts_json, rules_json, tz_label, RULE_GLOSSARY};
use sealpilot_ai_kit::tools::{definitions, Tool};
use sealpilot_ai_kit::web::{now_ms, rules};
use sealpilot_ai_kit::{Data, Runner};
use sealpilot_core::query::local_time;
use sealpilot_kernel::{BoxFuture, Ctx, HookLimits, LlmTools, Manifest, Plugin, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const ID: &str = "mcp.server";
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const DAY: i64 = 86_400_000;

pub struct McpPlugin;

sealpilot_kernel::builtin!(|| Box::new(McpPlugin));

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(McpPlugin)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct McpSettings {
    pub enabled: bool,
    /// SHA-256 of the token, hex. The token itself is shown once and never stored.
    pub token_hash: Option<String>,
    pub token_created_at: Option<i64>,
}

impl Plugin for McpPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            ctx.rpc("settings", |ctx: Ctx, _| async move { view(&ctx).await })?;
            ctx.rpc("set_enabled", |ctx: Ctx, b: Value| async move {
                let mut m = load(&ctx).await?;
                m.enabled = b.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                store(&ctx, &m).await?;
                view(&ctx).await
            })?;
            ctx.rpc("new_token", |ctx: Ctx, _| async move {
                let mut b = [0u8; 32];
                rand::rngs::SysRng.try_fill_bytes(&mut b).expect("os rng");
                let token = format!("spm_{}", hex::encode(b));
                let mut m = load(&ctx).await?;
                m.token_hash = Some(hash(&token));
                m.token_created_at = Some(now_ms());
                store(&ctx, &m).await?;
                let mut v = view(&ctx).await?;
                v["token"] = json!(token);
                Ok(v)
            })?;
            ctx.rpc("delete_token", |ctx: Ctx, _| async move {
                let mut m = load(&ctx).await?;
                m.token_hash = None;
                m.token_created_at = None;
                store(&ctx, &m).await?;
                view(&ctx).await
            })?;
            let (c1, c2) = (ctx.clone(), ctx.clone());
            ctx.hook(
                Router::new()
                    .route(
                        "/",
                        get(not_allowed).post(move |headers: HeaderMap, body: String| {
                            let ctx = c1.clone();
                            async move { handle(&ctx, &headers, None, &body).await }
                        }),
                    )
                    .route(
                        "/{token}",
                        get(not_allowed).post(
                            move |Path(token): Path<String>, headers: HeaderMap, body: String| {
                                let ctx = c2.clone();
                                async move { handle(&ctx, &headers, Some(&token), &body).await }
                            },
                        ),
                    ),
                HookLimits {
                    max_body: 256 << 10,
                    per_hour: 3600,
                    require_token: false,
                },
            )?;
            Ok(())
        })
    }
}

async fn load(ctx: &Ctx) -> Result<McpSettings> {
    Ok(ctx
        .legacy_setting("mcp")?
        .get()
        .await?
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default())
}

async fn store(ctx: &Ctx, m: &McpSettings) -> Result<()> {
    ctx.legacy_setting("mcp")?
        .set(&serde_json::to_string(m)?)
        .await
}

pub fn hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Constant-time comparison of two hex hashes.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// Calls per local day (UTC days are close enough for "used N times in 30 days").
#[derive(Default, Serialize, Deserialize)]
struct Usage {
    days: Vec<(i64, u64)>,
    last: Option<i64>,
}

async fn count_call(ctx: &Ctx) {
    let now = now_ms();
    let mut u: Usage = ctx
        .kv()
        .get("usage")
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let day = now.div_euclid(DAY) * DAY;
    match u.days.last_mut() {
        Some((d, n)) if *d == day => *n += 1,
        _ => u.days.push((day, 1)),
    }
    u.days.retain(|(d, _)| *d >= now - 31 * DAY);
    u.last = Some(now);
    if let Err(e) = ctx.kv().set("usage", &u).await {
        tracing::debug!(plugin = ID, error = %e, "mcp usage not counted");
    }
}

async fn view(ctx: &Ctx) -> Result<Value> {
    let m = load(ctx).await?;
    let u: Usage = ctx.kv().get("usage").await?.unwrap_or_default();
    let since = now_ms() - 30 * DAY;
    let calls: u64 = u
        .days
        .iter()
        .filter(|(d, _)| *d + DAY > since)
        .map(|(_, n)| n)
        .sum();
    Ok(json!({
        "enabled": m.enabled,
        "token_set": m.token_hash.is_some(),
        "token_created_at": m.token_created_at,
        "calls_30_days": calls,
        "last_used_at": u.last,
    }))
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

/// No server-to-client stream is offered.
async fn not_allowed() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(axum::http::header::ALLOW, "POST")],
    )
        .into_response()
}

/// Checks the switch, the token and the Origin header. `path_token` is the `/<token>` form.
async fn admit(
    ctx: &Ctx,
    headers: &HeaderMap,
    path_token: Option<&str>,
) -> std::result::Result<(), Response> {
    // Browsers send Origin; agents calling from their servers do not. Refusing browser requests keeps web
    // pages (DNS rebinding) away from the endpoint.
    if headers.contains_key(axum::http::header::ORIGIN) {
        return Err(deny(
            StatusCode::FORBIDDEN,
            "browser requests are not accepted",
        ));
    }
    let m = load(ctx).await.map_err(|_| {
        deny(
            StatusCode::SERVICE_UNAVAILABLE,
            "the settings cannot be read",
        )
    })?;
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

async fn handle(ctx: &Ctx, headers: &HeaderMap, token: Option<&str>, body: &str) -> Response {
    if let Err(r) = admit(ctx, headers, token).await {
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
            if let Some(r) = one(ctx, m).await {
                out.push(r);
            }
        }
        return if out.is_empty() {
            StatusCode::ACCEPTED.into_response()
        } else {
            Json(Value::Array(out)).into_response()
        };
    }
    match one(ctx, msg).await {
        Some(r) => Json(r).into_response(),
        // Notifications and responses get no body.
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// Answers one JSON-RPC message; None for notifications.
async fn one(ctx: &Ctx, m: Value) -> Option<Value> {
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
        "tools/call" => Ok(call(ctx, &params).await),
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

async fn call(ctx: &Ctx, params: &Value) -> Value {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    let r = run(ctx, &name, args).await;
    // Counted for the settings card ("used N times, last at …").
    count_call(ctx).await;
    match r {
        Ok(text) => json!({"content": [{"type": "text", "text": text}], "isError": false}),
        Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
    }
}

async fn run(ctx: &Ctx, name: &str, args: Value) -> std::result::Result<String, String> {
    let rules = rules(ctx)
        .await
        .map_err(|_| "cannot read the rules".to_string())?;
    let data = Data::load(ctx, &rules).await.map_err(|e| e.to_string())?;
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
            "accounts": accounts_json(ctx, &data).await,
            "rules": rules_json(&rules),
            "rule_names": RULE_GLOSSARY,
            "currency": "USD",
        })
        .to_string());
    }
    if !tools().iter().any(|t| t.name == name) {
        return Err(format!("unknown tool {name}"));
    }
    Runner {
        ctx,
        data: &data,
        checkins: None,
    }
    .run(name, &args)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    sealpilot_kernel::assert_manifest!("plugin.toml");

    #[test]
    fn compares_hashes() {
        assert!(same(&hash("a"), &hash("a")));
        assert!(!same(&hash("a"), &hash("b")));
    }
}
