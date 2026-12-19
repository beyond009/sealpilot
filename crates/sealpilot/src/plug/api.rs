//! The plugin manager API (`/api/kernel/*`, owner session) and plugin browser bundles (`/plugins/<id>/…`).

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{Stream, StreamExt};
use rust_embed::RustEmbed;
use sealpilot_kernel::{KernelError, Manifest, Permission, PluginStatus, Trust, TRADE_EVENTS};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::Authed;
use crate::{ApiError, AppState};

/// Browser bundles of the built-in plugins, built by `web/` into `dist/plugins/<id>/`.
#[derive(RustEmbed)]
#[folder = "../../web/dist/plugins"]
struct BuiltinBundles;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/plugins", get(list))
        .route("/plugins/{id}/enable", post(enable))
        .route("/plugins/{id}/disable", post(disable))
        .route("/plugins/{id}/config", axum::routing::put(configure))
        .route(
            "/plugins/{id}/hook-token",
            post(rotate_token).delete(clear_token),
        )
        .route("/plugins/{id}/uninstall", post(uninstall))
        .route("/audit", get(audit))
        .route("/events", get(events))
        .route("/client-plugins", get(client_plugins))
        .route("/dev-mode", get(get_dev_mode).put(put_dev_mode))
}

fn kernel_error(e: anyhow::Error) -> ApiError {
    match KernelError::of(&e) {
        Some(KernelError::UnknownPlugin(_)) => {
            ApiError::new(StatusCode::NOT_FOUND, "no such plugin")
        }
        Some(KernelError::InvalidConfig(p)) => ApiError::with_details(
            StatusCode::BAD_REQUEST,
            "the configuration does not match the plugin's schema",
            json!(p),
        ),
        Some(KernelError::Conflict(m)) => ApiError::new(StatusCode::CONFLICT, m.clone()),
        Some(KernelError::PermissionDenied { permission, .. }) => {
            ApiError::new(StatusCode::FORBIDDEN, format!("not allowed: {permission}"))
        }
        Some(KernelError::InvalidManifest(m)) => ApiError::new(StatusCode::BAD_REQUEST, m.clone()),
        _ => {
            tracing::error!("plugin manager: {e:#}");
            ApiError::internal()
        }
    }
}

/// What the page shows instead of a secret configuration value.
pub const SECRET_MASK: &str = "••••";

/// Top-level configuration fields that hold secrets: marked `writeOnly` or `format: password` in the schema, or
/// named like one.
fn secret_fields(schema: Option<&Value>, config: Option<&Value>) -> Vec<String> {
    let looks_secret = |k: &str| {
        let k = k.to_ascii_lowercase();
        [
            "secret",
            "token",
            "password",
            "api_key",
            "apikey",
            "passphrase",
            "webhook",
        ]
        .iter()
        .any(|w| k.contains(w))
    };
    let mut out = Vec::new();
    if let Some(props) = schema.and_then(|s| s["properties"].as_object()) {
        for (k, p) in props {
            if p["writeOnly"] == json!(true) || p["format"] == json!("password") || looks_secret(k)
            {
                out.push(k.clone());
            }
        }
    }
    if let Some(o) = config.and_then(Value::as_object) {
        out.extend(o.keys().filter(|k| looks_secret(k)).cloned());
    }
    out.sort();
    out.dedup();
    out
}

/// The configuration as the page sees it: secret fields that are set become [`SECRET_MASK`].
fn masked_config(schema: Option<&Value>, config: Option<Value>) -> Option<Value> {
    let mut c = config?;
    for k in secret_fields(schema, Some(&c)) {
        if let Some(v) = c.get_mut(&k) {
            if v.as_str().is_some_and(|s| !s.is_empty()) {
                *v = json!(SECRET_MASK);
            }
        }
    }
    Some(c)
}

/// A submitted configuration: a secret field still showing [`SECRET_MASK`] keeps its stored value.
fn unmask_config(schema: Option<&Value>, stored: Option<&Value>, mut config: Value) -> Value {
    for k in secret_fields(schema, Some(&config)) {
        if config.get(&k).and_then(Value::as_str) == Some(SECRET_MASK) {
            match stored.and_then(|s| s.get(&k)) {
                Some(old) => config[&k] = old.clone(),
                None => {
                    if let Some(o) = config.as_object_mut() {
                        o.remove(&k);
                    }
                }
            }
        }
    }
    config
}

fn trust_name(t: Trust) -> &'static str {
    match t {
        Trust::Official => "official",
        Trust::Reviewed => "reviewed",
        Trust::Developer => "developer",
    }
}

fn ui_slots(m: &Manifest) -> Vec<String> {
    m.grants
        .iter()
        .filter_map(|p| match p {
            Permission::Ui { slot } => Some(slot.clone()),
            _ => None,
        })
        .collect()
}

fn events_of(list: &[sealpilot_kernel::EventRef]) -> Vec<String> {
    list.iter()
        .map(|e| format!("{}@{}", e.name, e.version))
        .collect()
}

/// Whether the plugin has a browser part, and where its bundle is served.
fn bundle_url(s: &AppState, m: &Manifest, trust: Trust) -> Option<String> {
    m.client_entry.as_ref()?;
    let present = match trust {
        Trust::Official => BuiltinBundles::get(&format!("{}/client.js", m.id)).is_some(),
        _ => s.plug.wasm.find(&m.id).is_some_and(|l| l.client),
    };
    present.then(|| format!("/plugins/{}/client.js", m.id))
}

/// The plugin's browser part runs in a sandboxed frame: always outside the official tier, or when asked.
fn sandboxed(m: &Manifest, trust: Trust) -> bool {
    trust != Trust::Official || m.client_sandbox
}

async fn describe(s: &AppState, st: &PluginStatus, owners: &[(String, String)]) -> Value {
    let k = &s.kernel;
    let Some(m) = k.manifest(&st.id) else {
        return Value::Null;
    };
    let permissions: Vec<Value> = m
        .grants
        .iter()
        .map(|p| json!({"permission": p.to_string(), "risk": p.risk()}))
        .collect();
    let provides: Vec<Value> = k
        .services()
        .into_iter()
        .filter(|sv| sv.provider.as_deref() == Some(st.id.as_str()))
        .map(|sv| json!({"kind": sv.kind, "name": sv.name}))
        .collect();
    let (api, hooks) = k.mounted(&st.id);
    let has_hook = m.grants.has(&Permission::Route {
        route: sealpilot_kernel::RouteKind::Hook,
    });
    let mut schema = k.config_schema(&st.id);
    if let Some(sc) = schema.as_mut() {
        // Strip `$schema`: the form does not need the meta-schema URL.
        if let Some(o) = sc.as_object_mut() {
            o.remove("$schema");
        }
    }
    json!({
        "id": st.id,
        "name": m.name,
        "description": m.description,
        "version": m.version,
        "kind": m.kind,
        "trust": trust_name(st.trust),
        "default_on": m.default_on,
        "license": m.license,
        "repository": m.repository,
        "status": st.state,
        "enabled": st.enabled,
        "auto_disabled": st.auto_disabled,
        "failures": st.recent_failures,
        "last_error": st.last_error,
        "permissions": permissions,
        "events": {
            "listen": events_of(&m.events.listen),
            "emit": events_of(&m.events.emit),
            "waterfall": events_of(&m.events.waterfall),
            "answer": events_of(&m.events.answer),
        },
        "llm": m.llm.use_llm.then(|| json!({"purpose": m.llm.purpose})),
        "inject": {"required": m.inject.required, "optional": m.inject.optional},
        "config": masked_config(schema.as_ref(), k.config(&st.id)),
        "secret_fields": secret_fields(schema.as_ref(), k.config(&st.id).as_ref()),
        "config_schema": schema,
        "hook": has_hook.then(|| json!({
            "path": format!("/hook/{}/", st.id),
            "token_set": k.has_hook_token(&st.id),
        })),
        "extensions": {
            "effects": k.effects(&st.id),
            "live_effects": st.live_effects,
            "live_tasks": st.live_tasks,
            "routes": api,
            "hooks": hooks,
            "handlers": k.handlers(&st.id),
            "services": provides,
            "ui": ui_slots(m),
            "rpc": m.client_remote,
            "tables": owners.iter().filter(|(_, p)| p == &st.id).map(|(t, _)| t).collect::<Vec<_>>(),
        },
        "client": bundle_url(s, m, st.trust).map(|u| json!({"bundle": u, "sandbox": sandboxed(m, st.trust)})),
    })
}

/// GET /api/kernel/plugins
async fn list(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let k = &s.kernel;
    let owners = k.table_owners().await.unwrap_or_default();
    let mut status = k.status();
    status.sort_by(|a, b| a.id.cmp(&b.id));
    let mut plugins = Vec::new();
    for st in &status {
        plugins.push(describe(&s, st, &owners).await);
    }
    let services: Vec<Value> = k
        .services()
        .into_iter()
        .map(|sv| json!({"kind": sv.kind, "name": sv.name, "provider": sv.provider}))
        .collect();
    Ok(Json(json!({
        "plugins": plugins,
        "services": services,
        "dev_mode": super::wasm::dev_mode(&s).await,
        "rejected": k.rejected().into_iter().map(|(id, why)| json!({"id": id, "error": why})).collect::<Vec<_>>(),
    })))
}

async fn one(s: &AppState, id: &str) -> Result<Json<Value>, ApiError> {
    let owners = s.kernel.table_owners().await.unwrap_or_default();
    let st = s
        .kernel
        .status()
        .into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such plugin"))?;
    Ok(Json(describe(s, &st, &owners).await))
}

async fn enable(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    s.kernel.enable(&id).await.map_err(kernel_error)?;
    s.kernel.settle().await;
    one(&s, &id).await
}

async fn disable(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    s.kernel.disable(&id).await.map_err(kernel_error)?;
    one(&s, &id).await
}

async fn configure(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(config): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    if s.kernel.manifest(&id).is_none() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "no such plugin"));
    }
    // A secret field still showing the mask keeps its stored value.
    let config = unmask_config(
        s.kernel.config_schema(&id).as_ref(),
        s.kernel.config(&id).as_ref(),
        config,
    );
    s.kernel
        .configure(&id, config)
        .await
        .map_err(kernel_error)?;
    s.kernel.settle().await;
    one(&s, &id).await
}

/// POST /api/kernel/plugins/<id>/hook-token: a new token, replacing the old one. Shown once.
async fn rotate_token(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let m = s
        .kernel
        .manifest(&id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such plugin"))?;
    if !m.grants.has(&Permission::Route {
        route: sealpilot_kernel::RouteKind::Hook,
    }) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "this plugin has no hook",
        ));
    }
    let token = s
        .kernel
        .rotate_hook_token(&id)
        .await
        .map_err(kernel_error)?;
    Ok(Json(
        json!({"token": token, "path": format!("/hook/{id}/")}),
    ))
}

async fn clear_token(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if s.kernel.manifest(&id).is_none() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "no such plugin"));
    }
    s.kernel.clear_hook_token(&id).await.map_err(kernel_error)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct UninstallBody {
    #[serde(default)]
    purge_data: bool,
}

/// POST /api/kernel/plugins/<id>/uninstall: built-ins cannot be removed (only turned off).
async fn uninstall(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(b): Json<UninstallBody>,
) -> Result<Json<Value>, ApiError> {
    let st = s
        .kernel
        .status()
        .into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such plugin"))?;
    if st.trust == Trust::Official {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "built-in plugins cannot be uninstalled; turn them off instead",
        ));
    }
    let dropped = s
        .kernel
        .uninstall(&id, b.purge_data)
        .await
        .map_err(kernel_error)?;
    Ok(Json(json!({"ok": true, "dropped_tables": dropped})))
}

#[derive(Deserialize)]
struct AuditQuery {
    plugin: Option<String>,
    days: Option<i64>,
    limit: Option<i64>,
}

/// GET /api/kernel/audit?plugin=&days=7
async fn audit(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Query(q): Query<AuditQuery>,
) -> Result<Json<Value>, ApiError> {
    let days = q.days.unwrap_or(7).clamp(1, 90);
    let since = crate::now_ms() - days * 86_400_000;
    let rows = s
        .kernel
        .audit_since(
            q.plugin.as_deref(),
            since,
            q.limit.unwrap_or(500).clamp(1, 5000),
        )
        .await
        .map_err(kernel_error)?;
    Ok(Json(json!({"entries": rows, "since": since})))
}

/// Event types the browser may see: listened to by an enabled plugin with a browser part, and for trade events
/// only if that plugin may read trades.
fn browser_events(s: &AppState) -> BTreeSet<(String, u32)> {
    let k = &s.kernel;
    let mut out = BTreeSet::new();
    for st in k.status().into_iter().filter(|p| p.enabled) {
        let Some(m) = k.manifest(&st.id) else {
            continue;
        };
        if bundle_url(s, m, st.trust).is_none() {
            continue;
        }
        let trades = m.grants.allows_read("trades", None) || m.grants.trade_accounts().is_some();
        for e in &m.events.listen {
            if TRADE_EVENTS.contains(&e.name.as_str()) && !trades {
                continue;
            }
            out.insert((e.name.clone(), e.version));
        }
    }
    out
}

/// GET /api/kernel/events: server-sent events for browser plugins. Account labels are stripped from payloads;
/// a heartbeat comment goes out every 15 s.
async fn events(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let rx = s.kernel.subscribe();
    let weak = Arc::downgrade(&s);
    let stream = tokio_stream::wrappers::BroadcastStream::new(rx).filter_map(move |ev| {
        let weak = weak.clone();
        async move {
            let ev = ev.ok()?;
            let s = weak.upgrade()?;
            if !browser_events(&s).contains(&(ev.event.clone(), ev.version)) {
                return None;
            }
            let mut payload = ev.payload;
            let labels = s.plug.labels.current();
            crate::ai::tools::strip_labels(&mut payload, &labels);
            let data = json!({
                "type": format!("{}@{}", ev.event, ev.version),
                "seq": ev.seq,
                "ts": crate::now_ms(),
                "payload": payload,
            });
            Some(Ok(SseEvent::default().data(data.to_string())))
        }
    });
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("heartbeat"),
    )
}

/// GET /api/kernel/client-plugins: enabled plugins with a browser part, for the page's plugin host.
async fn client_plugins(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Result<Json<Value>, ApiError> {
    let k = &s.kernel;
    let mut out = Vec::new();
    for st in k.status().into_iter().filter(|p| p.enabled) {
        let Some(m) = k.manifest(&st.id) else {
            continue;
        };
        let Some(bundle) = bundle_url(&s, m, st.trust) else {
            continue;
        };
        let name: BTreeMap<String, String> = m.name.0.clone();
        out.push(json!({
            "manifest": {
                "id": m.id,
                "name": name,
                "version": m.version,
                "sandbox": sandboxed(m, st.trust),
                "permissions": {"ui": ui_slots(m)},
                "events": {"listen": events_of(&m.events.listen)},
                "client": {"remote": m.client_remote},
            },
            "bundle": bundle,
            "trust": trust_name(st.trust),
            "inject": m.inject.required,
            "active": matches!(st.state, sealpilot_kernel::PluginState::Active),
        }));
    }
    let services: BTreeSet<String> = k.services().into_iter().map(|sv| sv.kind).collect();
    Ok(Json(json!({
        "plugins": out,
        "services": services,
        "dev_mode": super::wasm::dev_mode(&s).await,
    })))
}

async fn get_dev_mode(_: Authed, State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "on": super::wasm::dev_mode(&s).await,
        "dir": s.plug.wasm.dir.display().to_string(),
        "loaded": s.plug.wasm.loaded().into_iter().map(|l| l.id).collect::<Vec<_>>(),
    }))
}

#[derive(Deserialize)]
struct DevModeBody {
    on: bool,
}

/// PUT /api/kernel/dev-mode {on}: turning it on loads the developer directory now; off unloads those plugins.
async fn put_dev_mode(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<DevModeBody>,
) -> Result<Json<Value>, ApiError> {
    super::wasm::set_dev_mode(&s, b.on)
        .await
        .map_err(|_| ApiError::internal())?;
    let mut errors = Vec::new();
    if b.on {
        if let Err(e) = s.plug.wasm.load_all(&s).await {
            errors.push(format!("{e:#}"));
        }
        s.kernel.settle().await;
    } else {
        s.plug.wasm.unload_all(&s.kernel).await;
    }
    tracing::warn!(on = b.on, "plugin developer mode changed");
    Ok(Json(json!({
        "on": b.on,
        "loaded": s.plug.wasm.loaded().into_iter().map(|l| l.id).collect::<Vec<_>>(),
        "errors": errors,
    })))
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

fn safe_path(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 200
        && p.split('/').all(|seg| {
            !seg.is_empty()
                && seg != "."
                && seg != ".."
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        })
}

/// GET /plugins/<id>/<file>: a plugin's browser bundle and assets, for enabled plugins only. Built-ins come from
/// the embedded web build, WASM plugins from their directory.
pub async fn bundle(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path((id, file)): Path<(String, String)>,
) -> Response {
    let not_found = || StatusCode::NOT_FOUND.into_response();
    if !safe_path(&file) || !sealpilot_kernel::validate_id(&id).is_ok() {
        return not_found();
    }
    let Some(st) = s
        .kernel
        .status()
        .into_iter()
        .find(|p| p.id == id && p.enabled)
    else {
        return not_found();
    };
    let bytes: Option<Vec<u8>> = match st.trust {
        Trust::Official => {
            BuiltinBundles::get(&format!("{id}/{file}")).map(|f| f.data.into_owned())
        }
        _ => match s.plug.wasm.find(&id) {
            Some(l) => std::fs::read(l.dir.join(&file)).ok().filter(|_| {
                // Only the browser part, never the component or the manifest.
                !file.ends_with(".wasm") && !file.ends_with(".toml")
            }),
            None => None,
        },
    };
    match bytes {
        Some(b) => (
            [
                (
                    header::CONTENT_TYPE,
                    HeaderValue::from_static(content_type(&file)),
                ),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            ],
            b,
        )
            .into_response(),
        None => not_found(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_masked_and_kept() {
        let schema = json!({"properties": {"url": {"type": "string"}, "key": {"type": "string", "writeOnly": true}}});
        let stored = json!({"url": "https://x", "key": "s3cret", "bot_token": "t0k"});
        let shown = masked_config(Some(&schema), Some(stored.clone())).unwrap();
        assert_eq!(
            shown,
            json!({"url": "https://x", "key": SECRET_MASK, "bot_token": SECRET_MASK})
        );
        let back = unmask_config(
            Some(&schema),
            Some(&stored),
            json!({"url": "https://y", "key": SECRET_MASK, "bot_token": "new"}),
        );
        assert_eq!(
            back,
            json!({"url": "https://y", "key": "s3cret", "bot_token": "new"})
        );
        let fresh = unmask_config(Some(&schema), None, json!({"key": SECRET_MASK}));
        assert_eq!(fresh, json!({}));
    }
}
