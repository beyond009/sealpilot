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
use sealpilot_kernel::{KernelError, Manifest, Permission, PluginStatus, Trust};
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
        .route("/plugins/{id}/rollback", get(rollback_plan).post(rollback))
        // Signed packages and the marketplace.
        .route("/install/settings", get(install_settings))
        .route("/install/index-url", axum::routing::put(put_index_url))
        .route("/install/keys", post(add_key))
        .route("/install/keys/{key_id}", axum::routing::delete(remove_key))
        .route(
            "/install/upload",
            post(upload).layer(axum::extract::DefaultBodyLimit::max(
                sp_plugin::spx::MAX_SPX_BYTES + (64 << 10),
            )),
        )
        .route("/install/market", post(install_from_market))
        .route("/install/confirm", post(confirm_install))
        .route(
            "/install/staged/{token}",
            axum::routing::delete(cancel_install),
        )
        .route("/installed", get(installed))
        .route("/market", get(market))
        // Process plugins (developer mode).
        .route("/process", get(list_processes).post(register_process))
        .route(
            "/process/{id}/token",
            post(rotate_process_token).delete(revoke_process_token),
        )
        .route(
            "/process/{id}/rpc",
            post(process_rpc).layer(axum::extract::DefaultBodyLimit::max(
                super::process::MAX_RPC_BYTES,
            )),
        )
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

/// Whether the plugin has a browser part, and where its bundle is served. WASM plugins (packages and the
/// developer directory) serve theirs from disk; built-ins from the embedded web build.
fn bundle_url(s: &AppState, m: &Manifest, trust: Trust) -> Option<String> {
    m.client_entry.as_ref()?;
    if let Some(l) = s.plug.wasm.find(&m.id) {
        return l.client.map(|c| format!("/plugins/{}/{c}", m.id));
    }
    (trust == Trust::Official && BuiltinBundles::get(&format!("{}/client.js", m.id)).is_some())
        .then(|| format!("/plugins/{}/client.js", m.id))
}

/// The plugin's browser part runs in a sandboxed frame: always outside the built-in official plugins, or when
/// asked. An installed package is sandboxed even when the marketplace signed it as official.
fn sandboxed(s: &AppState, m: &Manifest, trust: Trust) -> bool {
    trust != Trust::Official || m.client_sandbox || s.plug.wasm.find(&m.id).is_some()
}

/// Where a plugin comes from: `builtin`, `package`, `dev` (developer directory) or `process`.
fn source_of(s: &AppState, id: &str) -> &'static str {
    if s.plug.process.find(id).is_some() {
        "process"
    } else if let Some(l) = s.plug.wasm.find(id) {
        match l.source {
            super::wasm::Source::Package => "package",
            super::wasm::Source::Dev => "dev",
        }
    } else {
        "builtin"
    }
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
        "client": bundle_url(s, m, st.trust).map(|u| json!({"bundle": u, "sandbox": sandboxed(s, m, st.trust)})),
        "source": source_of(s, &st.id),
        "package": s.plug.install.locked(&st.id).map(|l| json!({
            "signer": l.signer,
            "signer_key_id": l.signer_key_id,
            "official_key": l.official_key,
            "sha256": l.sha256,
            "installed_at": l.installed_at,
            "attestation": l.attestation,
            "revoked": l.revoked,
            "previous": l.previous.as_ref().map(|p| &p.version),
        })),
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
        "rejected": k.rejected().into_iter().map(|(id, why)| json!({"id": id, "error": why}))
            .chain(s.plug.install.problems().into_iter().map(|(id, why)| json!({"id": id, "error": why})))
            .collect::<Vec<_>>(),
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
    // Built-ins cannot be removed; an installed package can, even one the marketplace signed as official.
    if st.trust == Trust::Official && s.plug.wasm.find(&id).is_none() {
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
    // The package files, its plugins.lock entry, a process registration.
    s.plug.wasm.forget(&id);
    let package = super::install::forget_package(&s, &id).await.map_err(|e| {
        tracing::error!(plugin = %id, "package files not removed: {e:#}");
        ApiError::internal()
    })?;
    super::process::forget(&s, &id).await.map_err(|e| {
        tracing::error!(plugin = %id, "process registration not removed: {e:#}");
        ApiError::internal()
    })?;
    tracing::warn!(plugin = %id, purge = b.purge_data, "plugin uninstalled");
    Ok(Json(
        json!({"ok": true, "dropped_tables": dropped, "package_removed": package}),
    ))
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

/// The enabled plugins with a browser part that may receive this event: the manifest listens to it and the
/// plugin's grants cover it, with the kernel listeners' rule ([`Kernel::may_receive`]): trade events need
/// `read:trades`, and a filtered grant receives only its accounts' events.
///
/// [`Kernel::may_receive`]: sealpilot_kernel::Kernel::may_receive
fn audience(s: &AppState, ev: &sealpilot_kernel::TappedEvent) -> Vec<String> {
    let k = &s.kernel;
    k.status()
        .into_iter()
        .filter(|st| st.enabled && k.may_receive(&st.id, ev))
        .filter(|st| {
            k.manifest(&st.id)
                .is_some_and(|m| bundle_url(s, m, st.trust).is_some())
        })
        .map(|st| st.id)
        .collect()
}

/// GET /api/kernel/events: server-sent events for browser plugins. Each event carries `to`, the plugins that may
/// receive it (see [`audience`]); the page's plugin host hands it to those plugins only, so a sandboxed plugin
/// never sees an account its grants do not cover. One stream serves every plugin, so the page stays within the
/// browser's per-origin connection limit. Account labels and account fields are stripped from payloads; a
/// heartbeat comment goes out every 15 s.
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
            // The pipeline self-test's synthetic events stay on the server.
            if ev.test {
                return None;
            }
            let s = weak.upgrade()?;
            // Decided on the full payload, before the account fields are stripped.
            let to = audience(&s, &ev);
            if to.is_empty() {
                return None;
            }
            let mut payload = ev.payload;
            let labels = s.plug.labels.current();
            crate::plug::strip_labels(&mut payload, &labels);
            let data = json!({
                "type": format!("{}@{}", ev.event, ev.version),
                "seq": ev.seq,
                "ts": crate::now_ms(),
                "payload": payload,
                "to": to,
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
                "sandbox": sandboxed(&s, m, st.trust),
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
        super::process::load_all(&s).await;
        s.kernel.settle().await;
    } else {
        s.plug.wasm.unload_all(&s.kernel).await;
        super::process::unload_all(&s).await;
    }
    tracing::warn!(on = b.on, "plugin developer mode changed");
    Ok(Json(json!({
        "on": b.on,
        "loaded": s.plug.wasm.loaded().into_iter().map(|l| l.id).collect::<Vec<_>>(),
        "errors": errors,
    })))
}

// ---- packages and the marketplace ----------------------------------------------------------------------------

fn install_error(e: super::install::InstallError) -> ApiError {
    use super::install::InstallError as E;
    match e {
        E::Refused(r) => {
            tracing::warn!("plugin package refused: {r}");
            let details = serde_json::to_value(&r).unwrap_or(Value::Null);
            ApiError::with_details(StatusCode::UNPROCESSABLE_ENTITY, r.to_string(), details)
        }
        E::Stop {
            code,
            message,
            details,
        } => {
            let status = match code {
                "consent_required" | "same_version" | "id_taken" | "irreversible_migrations" => {
                    StatusCode::CONFLICT
                }
                "fetch" => StatusCode::BAD_GATEWAY,
                "expired" | "not_installed" | "no_previous" | "not_listed" => StatusCode::NOT_FOUND,
                "attestation" | "signer" | "trust" | "manifest" | "register" => {
                    StatusCode::UNPROCESSABLE_ENTITY
                }
                _ => StatusCode::BAD_REQUEST,
            };
            ApiError::with_details(status, message, json!({"code": code, "details": details}))
        }
        E::Internal(e) => kernel_error(e),
    }
}

/// GET /api/kernel/install/settings
async fn install_settings(_: Authed, State(s): State<Arc<AppState>>) -> Json<Value> {
    use super::install;
    let owner: Vec<Value> = install::owner_keys(&s)
        .await
        .into_iter()
        .map(|k| {
            let id = sp_plugin::sign::PublicKey::from_minisign(&k.key)
                .map(|p| sp_plugin::sign::key_id_hex(&p.key_id))
                .unwrap_or_default();
            json!({"name": k.name, "key": k.key, "key_id": id, "added_at": k.added_at})
        })
        .collect();
    let official: Vec<Value> = s
        .plug
        .install
        .official_keys()
        .iter()
        .map(|k| json!({"name": k.name, "key_id": k.key_id()}))
        .collect();
    Json(json!({
        "index_url": install::index_url(&s).await,
        "trusted_keys": owner,
        "official_keys": official,
        "dev_mode": super::wasm::dev_mode(&s).await,
    }))
}

#[derive(Deserialize)]
struct IndexUrlBody {
    url: String,
}

/// PUT /api/kernel/install/index-url {url}: empty clears it.
async fn put_index_url(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<IndexUrlBody>,
) -> Result<Json<Value>, ApiError> {
    let url = super::install::set_index_url(&s, &b.url)
        .await
        .map_err(install_error)?;
    Ok(Json(json!({"index_url": url})))
}

#[derive(Deserialize)]
struct KeyBody {
    name: String,
    key: String,
}

/// POST /api/kernel/install/keys {name, key}: trust a third-party signing key.
async fn add_key(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<KeyBody>,
) -> Result<Json<Value>, ApiError> {
    let id = super::install::add_owner_key(&s, &b.name, &b.key)
        .await
        .map_err(install_error)?;
    Ok(Json(json!({"key_id": id})))
}

/// DELETE /api/kernel/install/keys/<key id>
async fn remove_key(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(key_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let removed = super::install::remove_owner_key(&s, &key_id)
        .await
        .map_err(kernel_error)?;
    if !removed {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "no such key"));
    }
    Ok(Json(json!({"ok": true})))
}

/// POST /api/kernel/install/upload (multipart: `package` = the .spx, `signature` = its .minisig): verifies and
/// stages; answers the consent payload.
async fn upload(
    _: Authed,
    State(s): State<Arc<AppState>>,
    mut mp: axum::extract::Multipart,
) -> Result<Json<Value>, ApiError> {
    let bad = |m: &str| ApiError::new(StatusCode::BAD_REQUEST, m.to_string());
    let (mut package, mut signature) = (None, None);
    while let Some(field) = mp
        .next_field()
        .await
        .map_err(|_| bad("the upload could not be read"))?
    {
        match field.name() {
            Some("package") => {
                package = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|_| bad("the package could not be read (too large?)"))?
                        .to_vec(),
                )
            }
            Some("signature") => {
                let b = field
                    .bytes()
                    .await
                    .map_err(|_| bad("the signature could not be read"))?;
                signature = Some(
                    String::from_utf8(b.to_vec()).map_err(|_| bad("the signature is not text"))?,
                )
            }
            _ => {}
        }
    }
    let package = package.ok_or_else(|| bad("choose a .spx package"))?;
    let signature = signature.ok_or_else(|| bad("choose its .minisig signature"))?;
    let v = super::install::stage(
        &s,
        package,
        signature,
        "upload",
        sp_plugin::verify::Expect::default(),
        super::attest::Attestation::none(),
    )
    .await
    .map_err(install_error)?;
    Ok(Json(v))
}

#[derive(Deserialize)]
struct MarketInstallBody {
    id: String,
    #[serde(default)]
    version: Option<String>,
}

/// POST /api/kernel/install/market {id, version?}: downloads from the index, verifies and stages.
async fn install_from_market(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<MarketInstallBody>,
) -> Result<Json<Value>, ApiError> {
    let v = super::install::stage_from_market(&s, &b.id, b.version.as_deref())
        .await
        .map_err(install_error)?;
    Ok(Json(v))
}

#[derive(Deserialize)]
struct ConfirmBody {
    token: String,
    /// The permissions the owner agreed to.
    #[serde(default)]
    consent: Vec<String>,
    #[serde(default)]
    enable: bool,
}

/// POST /api/kernel/install/confirm {token, consent, enable}
async fn confirm_install(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<ConfirmBody>,
) -> Result<Json<Value>, ApiError> {
    let entry = super::install::confirm(&s, &b.token, &b.consent, b.enable)
        .await
        .map_err(install_error)?;
    let id = entry.id.clone();
    let plugin = one(&s, &id).await.map(|j| j.0).unwrap_or(Value::Null);
    Ok(Json(json!({"installed": entry, "plugin": plugin})))
}

/// DELETE /api/kernel/install/staged/<token>
async fn cancel_install(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Json<Value> {
    Json(json!({"ok": super::install::cancel(&s, &token)}))
}

/// GET /api/kernel/installed: plugins.lock and load problems.
async fn installed(_: Authed, State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(super::install::installed(&s))
}

/// GET /api/kernel/market: fetches and verifies the index and revocation list now (the only time the app
/// contacts the marketplace), stops revoked plugins, and lists the index.
async fn market(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let v = super::install::check_market(&s)
        .await
        .map_err(install_error)?;
    Ok(Json(v))
}

/// GET /api/kernel/plugins/<id>/rollback: what going back does to the plugin's tables, for the dialog.
async fn rollback_plan(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let plan = super::install::rollback_plan(&s, &id)
        .await
        .map_err(install_error)?;
    Ok(Json(json!(plan)))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RollbackBody {
    /// The owner saw that some of the newer version's migrations cannot be undone, and goes back anyway.
    keep_newer_tables: bool,
}

/// POST /api/kernel/plugins/<id>/rollback `{keep_newer_tables?}`
async fn rollback(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Option<Json<RollbackBody>>,
) -> Result<Json<Value>, ApiError> {
    let keep = body.map(|b| b.0.keep_newer_tables).unwrap_or_default();
    let entry = super::install::rollback(&s, &id, keep)
        .await
        .map_err(install_error)?;
    let plugin = one(&s, &id).await.map(|j| j.0).unwrap_or(Value::Null);
    Ok(Json(json!({"installed": entry, "plugin": plugin})))
}

// ---- process plugins -------------------------------------------------------------------------------------------

/// GET /api/kernel/process
async fn list_processes(_: Authed, State(s): State<Arc<AppState>>) -> Json<Value> {
    let mut v = super::process::describe(&s).await;
    v["dev_mode"] = json!(super::wasm::dev_mode(&s).await);
    Json(v)
}

#[derive(Deserialize)]
struct ProcessBody {
    manifest: String,
    #[serde(default)]
    webhook: Option<String>,
}

/// POST /api/kernel/process {manifest, webhook?}: registers a process plugin; the token is shown once.
async fn register_process(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<ProcessBody>,
) -> Result<Json<Value>, ApiError> {
    let (id, token) = super::process::register_url(&s, &b.manifest, b.webhook.as_deref())
        .await
        .map_err(|e| match KernelError::of(&e) {
            Some(_) => kernel_error(e),
            None => ApiError::new(StatusCode::BAD_REQUEST, format!("{e:#}")),
        })?;
    Ok(Json(json!({
        "id": id,
        "token": token,
        "rpc_url": s.plug.process.rpc_url(&id),
    })))
}

/// POST /api/kernel/process/<id>/token: a new token (shown once); the old one stops working.
async fn rotate_process_token(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let token = super::process::rotate_token(&s, &id)
        .await
        .map_err(kernel_error)?;
    Ok(Json(json!({"token": token, "restarted": token.is_none()})))
}

/// DELETE /api/kernel/process/<id>/token: no token; every call is refused.
async fn revoke_process_token(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    super::process::revoke_token(&s, &id)
        .await
        .map_err(kernel_error)?;
    Ok(Json(json!({"ok": true})))
}

/// POST /api/kernel/process/<id>/rpc: JSON-RPC 2.0 from the process, with its bearer token (no session).
async fn process_rpc(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (status, v) = super::process::handle(&s, &id, &headers, &body).await;
    if status == StatusCode::NO_CONTENT {
        return status.into_response();
    }
    (status, Json(v)).into_response()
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
    let bytes: Option<Vec<u8>> = match s.plug.wasm.find(&id) {
        // Only the browser part, never the component, the manifest or the package.
        Some(l) => l
            .serves(&file)
            .then(|| std::fs::read(l.dir.join(&file)).ok())
            .flatten(),
        None if st.trust == Trust::Official => {
            BuiltinBundles::get(&format!("{id}/{file}")).map(|f| f.data.into_owned())
        }
        None => None,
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
