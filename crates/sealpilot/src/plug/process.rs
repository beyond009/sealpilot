//! Process plugins (`kind = "process"`): a program outside the app that talks JSON-RPC 2.0 over HTTP. Developer
//! mode only; never listed in the market. The protocol is in `docs/plugins/process-protocol.md`.
//!
//! Two ways to register one:
//!
//! - **URL** (from the plugin manager page): the owner pastes the manifest and, optionally, the loopback URL the
//!   process listens on (its webhook). The process is started by the owner; the kernel only talks to it.
//! - **Command** (from the data directory): `<data dir>/plugins/process/<name>/` holds `plugin.toml` and a
//!   `process.toml` with `command = ["python3", "stats.py"]` (run in that directory) and an optional `webhook`.
//!   The kernel starts the command when the plugin starts and stops it when it stops. A command can only be set
//!   by someone with access to the server's files, never through the web page, so a stolen session cannot run
//!   programs on the server.
//!
//! **Tokens.** The kernel issues a random token per plugin; only its sha256 is stored. A URL plugin's token is
//! shown once when registered or rotated. A command plugin gets a fresh token in `SEALPILOT_TOKEN` at every
//! start. Revoking clears the hash: every call is refused until a new token is issued.
//!
//! **Calls.** `POST /api/kernel/process/<id>/rpc` with `Authorization: Bearer <token>`. Every method is checked
//! exactly like the matching WASM host import: first [`sealpilot_wasm_host::checks`] with the grants built from
//! the manifest (the same function as for WASM plugins), then the kernel facility behind
//! [`super::wasm::KernelHostApi`], which checks the grant again. A denied call is answered with an error and
//! written to the audit log. The plugin must be enabled and running.
//!
//! **Pushes.** When the plugin has a webhook (loopback IP literal only, no redirects), the kernel posts the
//! events it listens to as JSON-RPC notifications, and forwards the browser's `[client] remote` rpc calls as
//! requests. Each push carries `X-SealPilot-Signature: sha256=<hex HMAC-SHA256 of the body>`, keyed with the
//! hex sha256 of the plugin's token.
//!
//! **Routes.** With `route:api` the plugin gets `/api/p/<id>/*` (behind the owner's session) and with
//! `route:hook` it gets `/hook/<id>/*` (the kernel's hook token, body cap and hourly rate limit), mounted through
//! [`Ctx::route`] / [`Ctx::hook`] exactly like a WASM plugin's routes, so the kernel's checks are the same. Each
//! request is forwarded to the webhook as a signed `route.handle` JSON-RPC request; its result is the response.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, StatusCode};
use base64::Engine as _;
use hmac::{KeyInit, Mac};
use sealpilot_kernel::{
    BoxFuture, Ctx, HookLimits, KernelError, Manifest, Migration, Permission, Plugin, PluginKind,
    Result, RouteKind, Trust,
};
use sealpilot_wasm_host::checks::{self, Check};
use sealpilot_wasm_host::{
    Dir as WDir, EventEnvelope, Grants as WGrants, HostApi, HttpRequest, Limits, LlmMessage,
    LlmRequest, LlmRole, LogLevel, Method, Notification as WNotification, PluginError, Severity,
    SignInput, TradeFilter,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::wasm::{wasm_grants, KernelHostApi};
use crate::AppState;

const REGISTRY_SETTING: &str = "plugins_process";
/// Calls per minute per process.
const RATE_PER_MINUTE: usize = 600;
/// Largest JSON-RPC request body.
pub const MAX_RPC_BYTES: usize = 2 << 20;
/// Most requests in one batch.
const MAX_BATCH: usize = 32;
const PUSH_TIMEOUT: Duration = Duration::from_secs(10);
/// Largest request body forwarded from `/api/p/<id>/*` (the same cap as a WASM plugin's routes; hooks are capped
/// lower by the kernel's [`HookLimits`]).
const MAX_ROUTE_BODY: usize = 1 << 20;

/// A process plugin registered from the page.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UrlReg {
    pub id: String,
    /// `plugin.toml`, as pasted.
    pub manifest: String,
    pub webhook: Option<String>,
    /// sha256 (hex) of the current token; `None` when revoked.
    pub token_hash: Option<String>,
    pub token_issued_at: Option<String>,
    pub created_at: String,
}

/// `process.toml` next to a command plugin's `plugin.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessToml {
    command: Vec<String>,
    #[serde(default)]
    webhook: Option<String>,
}

/// Where a loaded process plugin came from.
#[derive(Debug, Clone)]
pub enum Origin {
    Url,
    Command { dir: PathBuf, argv: Vec<String> },
}

#[derive(Debug, Clone)]
pub struct Loaded {
    pub id: String,
    pub origin: Origin,
    pub webhook: Option<String>,
}

/// Process plugin state, kept in [`super::Plug`].
pub struct Processes {
    /// Token hashes in force, by plugin id.
    tokens: Mutex<HashMap<String, String>>,
    loaded: Mutex<Vec<Loaded>>,
    rate: Mutex<HashMap<String, VecDeque<Instant>>>,
    http: reqwest::Client,
    /// Directory of command plugins (`<data dir>/plugins/process`); set at start.
    pub dir: Mutex<Option<PathBuf>>,
    /// The address processes call; defaults from `SEALPILOT_BIND`.
    pub rpc_base: Mutex<String>,
}

impl Default for Processes {
    fn default() -> Self {
        Processes {
            tokens: Mutex::default(),
            loaded: Mutex::default(),
            rate: Mutex::default(),
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(PUSH_TIMEOUT)
                .no_proxy()
                .build()
                .unwrap_or_default(),
            dir: Mutex::default(),
            rpc_base: Mutex::new(default_rpc_base()),
        }
    }
}

fn default_rpc_base() -> String {
    let bind = std::env::var("SEALPILOT_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let port = bind.rsplit(':').next().unwrap_or("8080");
    let host = match bind.rsplit_once(':').map(|(h, _)| h) {
        Some("0.0.0.0") | Some("[::]") | None => "127.0.0.1",
        Some(h) => h,
    };
    format!("http://{host}:{port}")
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn new_token() -> String {
    use rand::Rng;
    let mut b = [0u8; 32];
    rand::rng().fill_bytes(&mut b);
    format!(
        "spp_{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
    )
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

impl Processes {
    pub fn loaded(&self) -> Vec<Loaded> {
        lock(&self.loaded).clone()
    }

    pub fn find(&self, id: &str) -> Option<Loaded> {
        lock(&self.loaded).iter().find(|l| l.id == id).cloned()
    }

    pub fn rpc_url(&self, id: &str) -> String {
        format!("{}/api/kernel/process/{id}/rpc", lock(&self.rpc_base))
    }

    fn token_hash(&self, id: &str) -> Option<String> {
        lock(&self.tokens).get(id).cloned()
    }

    fn set_token_hash(&self, id: &str, hash: Option<String>) {
        let mut t = lock(&self.tokens);
        match hash {
            Some(h) => t.insert(id.to_string(), h),
            None => t.remove(id),
        };
    }

    /// Whether `token` is the plugin's current token (compared as hashes, in constant time).
    pub fn check_token(&self, id: &str, token: &str) -> bool {
        let Some(want) = self.token_hash(id) else {
            return false;
        };
        let have = hash_token(token);
        constant_time_eq(want.as_bytes(), have.as_bytes())
    }

    fn rate_ok(&self, id: &str) -> bool {
        let now = Instant::now();
        let mut r = lock(&self.rate);
        let w = r.entry(id.to_string()).or_default();
        while w
            .front()
            .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60))
        {
            w.pop_front();
        }
        if w.len() >= RATE_PER_MINUTE {
            return false;
        }
        w.push_back(now);
        true
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A webhook URL: `http` to a loopback IP literal (127.0.0.0/8 or ::1), no credentials.
pub fn valid_webhook(url: &str) -> std::result::Result<String, String> {
    let u = reqwest::Url::parse(url).map_err(|e| format!("not a URL: {e}"))?;
    if u.scheme() != "http" && u.scheme() != "https" {
        return Err("the webhook must be http".into());
    }
    let loopback = match u.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if !loopback {
        return Err(
            "the webhook must be on this machine: use 127.0.0.1 or [::1] (not a host name)".into(),
        );
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err("no credentials in the webhook URL".into());
    }
    Ok(u.into())
}

// ---- registry ------------------------------------------------------------------------------------------------

async fn registry(s: &AppState) -> Vec<UrlReg> {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
        .bind(REGISTRY_SETTING)
        .fetch_optional(&s.db)
        .await
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

async fn save_registry(s: &AppState, regs: &[UrlReg]) -> anyhow::Result<()> {
    sqlx::query("INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(REGISTRY_SETTING)
        .bind(serde_json::to_string(regs)?)
        .execute(&s.db)
        .await?;
    Ok(())
}

fn parse_manifest(text: &str) -> anyhow::Result<Manifest> {
    let m = Manifest::parse(text)?;
    anyhow::ensure!(m.kind == PluginKind::Process, "kind must be \"process\"");
    m.check_trust(Trust::Developer)?;
    Ok(m)
}

/// Registers a process plugin from the page. Returns its token, shown once.
pub async fn register_url(
    s: &AppState,
    manifest: &str,
    webhook: Option<&str>,
) -> anyhow::Result<(String, String)> {
    anyhow::ensure!(
        super::wasm::dev_mode(s).await,
        "process plugins need developer mode"
    );
    let m = parse_manifest(manifest)?;
    let webhook = match webhook.map(str::trim).filter(|w| !w.is_empty()) {
        Some(w) => Some(valid_webhook(w).map_err(|e| anyhow::anyhow!(e))?),
        None => None,
    };
    let mut regs = registry(s).await;
    anyhow::ensure!(
        !regs.iter().any(|r| r.id == m.id) && s.kernel.manifest(&m.id).is_none(),
        "{}: a plugin with this id is already loaded",
        m.id
    );
    let token = new_token();
    let reg = UrlReg {
        id: m.id.clone(),
        manifest: manifest.to_string(),
        webhook,
        token_hash: Some(hash_token(&token)),
        token_issued_at: Some(now_rfc3339()),
        created_at: now_rfc3339(),
    };
    load_url(s, &reg).await?;
    regs.push(reg);
    save_registry(s, &regs).await?;
    tracing::warn!(plugin = %m.id, "process plugin registered");
    Ok((m.id, token))
}

/// A new token for a plugin; the old one stops working. For a command plugin the process is restarted with it.
pub async fn rotate_token(s: &AppState, id: &str) -> anyhow::Result<Option<String>> {
    let Some(l) = s.plug.process.find(id) else {
        anyhow::bail!(KernelError::UnknownPlugin(id.into()));
    };
    match l.origin {
        Origin::Url => {
            let token = new_token();
            let mut regs = registry(s).await;
            if let Some(r) = regs.iter_mut().find(|r| r.id == id) {
                r.token_hash = Some(hash_token(&token));
                r.token_issued_at = Some(now_rfc3339());
            }
            save_registry(s, &regs).await?;
            s.plug.process.set_token_hash(id, Some(hash_token(&token)));
            tracing::warn!(plugin = %id, "process plugin token rotated");
            Ok(Some(token))
        }
        Origin::Command { .. } => {
            // A restart issues a new token to the new process.
            if s.kernel.status().iter().any(|p| p.id == id && p.enabled) {
                s.kernel.disable(id).await?;
                s.kernel.enable(id).await?;
            }
            Ok(None)
        }
    }
}

/// Clears the plugin's token: every call is refused until a new one is issued.
pub async fn revoke_token(s: &AppState, id: &str) -> anyhow::Result<()> {
    let Some(l) = s.plug.process.find(id) else {
        anyhow::bail!(KernelError::UnknownPlugin(id.into()));
    };
    if matches!(l.origin, Origin::Url) {
        let mut regs = registry(s).await;
        if let Some(r) = regs.iter_mut().find(|r| r.id == id) {
            r.token_hash = None;
            r.token_issued_at = None;
        }
        save_registry(s, &regs).await?;
    }
    s.plug.process.set_token_hash(id, None);
    tracing::warn!(plugin = %id, "process plugin token revoked");
    Ok(())
}

/// After the kernel uninstalled `id`: forgets a process plugin (and its registration). No-op for others.
pub async fn forget(s: &AppState, id: &str) -> anyhow::Result<bool> {
    let p = &s.plug.process;
    let was = p.find(id).is_some();
    lock(&p.loaded).retain(|l| l.id != id);
    p.set_token_hash(id, None);
    let mut regs = registry(s).await;
    let before = regs.len();
    regs.retain(|r| r.id != id);
    if regs.len() != before {
        save_registry(s, &regs).await?;
    }
    Ok(was || regs.len() != before)
}

async fn load_url(s: &AppState, reg: &UrlReg) -> anyhow::Result<()> {
    let m = parse_manifest(&reg.manifest)?;
    anyhow::ensure!(m.id == reg.id, "the manifest id changed");
    s.plug
        .process
        .set_token_hash(&reg.id, reg.token_hash.clone());
    register(s, m, Origin::Url, reg.webhook.clone(), Vec::new()).await
}

fn load_command_dir(dir: &Path) -> anyhow::Result<(Manifest, ProcessToml, Vec<Migration>)> {
    let m = parse_manifest(&std::fs::read_to_string(dir.join("plugin.toml"))?)?;
    let p: ProcessToml = toml_from(&std::fs::read_to_string(dir.join("process.toml"))?)?;
    anyhow::ensure!(!p.command.is_empty(), "process.toml: command is empty");
    let migrations = match &m.migrations {
        Some(rel) if dir.join(rel).is_dir() => Migration::load_dir(&dir.join(rel))?,
        _ => Vec::new(),
    };
    Ok((m, p, migrations))
}

fn toml_from(text: &str) -> anyhow::Result<ProcessToml> {
    Ok(toml::from_str(text)?)
}

/// Loads every process plugin: page registrations and command directories. Developer mode only.
pub async fn load_all(s: &AppState) {
    *lock(&s.plug.process.dir) = Some(s.plug.dir.join("process"));
    for reg in registry(s).await {
        if s.plug.process.find(&reg.id).is_some() {
            continue;
        }
        if let Err(e) = load_url(s, &reg).await {
            tracing::warn!(plugin = %reg.id, "process plugin not loaded: {e:#}");
        }
    }
    let dir = s.plug.dir.join("process");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("process.toml").is_file())
        .collect();
    dirs.sort();
    for d in dirs {
        let r = async {
            let (m, p, migrations) = load_command_dir(&d)?;
            if s.plug.process.find(&m.id).is_some() {
                return Ok(());
            }
            let webhook = match &p.webhook {
                Some(w) => Some(valid_webhook(w).map_err(|e| anyhow::anyhow!(e))?),
                None => None,
            };
            let origin = Origin::Command {
                dir: d.clone(),
                argv: p.command,
            };
            register(s, m, origin, webhook, migrations).await
        }
        .await;
        if let Err(e) = r {
            tracing::warn!(dir = %d.display(), "process plugin not loaded: {e:#}");
        }
    }
}

/// Unregisters every process plugin (developer mode turned off). Registrations and data stay.
pub async fn unload_all(s: &AppState) {
    let all: Vec<Loaded> = std::mem::take(&mut *lock(&s.plug.process.loaded));
    for l in all {
        if let Err(e) = s.kernel.uninstall(&l.id, false).await {
            tracing::warn!(plugin = %l.id, "process plugin not unloaded: {e:#}");
        }
        s.plug.process.set_token_hash(&l.id, None);
    }
}

async fn register(
    s: &AppState,
    m: Manifest,
    origin: Origin,
    webhook: Option<String>,
    migrations: Vec<Migration>,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        s.kernel.manifest(&m.id).is_none(),
        "{}: a plugin with this id is already loaded",
        m.id
    );
    let manifest = m.leak();
    let id = manifest.id.clone();
    let shared = Arc::new(Shared {
        manifest,
        origin: origin.clone(),
        webhook: webhook.clone(),
        migrations,
        ctxs: s.plug.wasm.ctxs.clone(),
        cell: s.plug.cell.clone(),
    });
    s.kernel
        .register(Box::new(ProcessPlugin(shared)), Trust::Developer)
        .await?;
    lock(&s.plug.process.loaded).push(Loaded {
        id: id.clone(),
        origin,
        webhook,
    });
    tracing::info!(plugin = %id, "process plugin registered");
    Ok(())
}

// ---- the kernel plugin ---------------------------------------------------------------------------------------

struct Shared {
    manifest: &'static Manifest,
    origin: Origin,
    webhook: Option<String>,
    migrations: Vec<Migration>,
    ctxs: Arc<Mutex<HashMap<String, Ctx>>>,
    cell: super::StateCell,
}

struct ProcessPlugin(Arc<Shared>);

impl Plugin for ProcessPlugin {
    fn manifest(&self) -> &'static Manifest {
        self.0.manifest
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let sh = self.0.clone();
            let id = sh.manifest.id.clone();
            if !sh.migrations.is_empty() {
                ctx.db().migrate(&sh.migrations).await?;
            }
            lock(&sh.ctxs).insert(id.clone(), ctx.clone());
            {
                let (ctxs, id2) = (sh.ctxs.clone(), id.clone());
                ctx.effect(
                    || Ok(()),
                    move |()| {
                        lock(&ctxs).remove(&id2);
                    },
                )?;
            }
            for ev in &sh.manifest.events.listen {
                let sh2 = sh.clone();
                let (name, version) = (ev.name.clone(), ev.version);
                ctx.on_json(&ev.name, ev.version, move |_, payload| {
                    let (sh, name) = (sh2.clone(), name.clone());
                    Box::pin(async move {
                        let params = json!({
                            "name": name,
                            "version": version,
                            "ts_ms": crate::now_ms(),
                            "payload": payload.as_ref(),
                        });
                        let body = json!({"jsonrpc": "2.0", "method": "event", "params": params});
                        if let Err(e) = push(&sh, &body).await {
                            tracing::warn!(plugin = %sh.manifest.id, "event push: {e:#}");
                        }
                    })
                })?;
            }
            for method in &sh.manifest.client_remote {
                let (sh2, m) = (sh.clone(), method.clone());
                ctx.rpc(method, move |_, args: Value| {
                    let (sh, m) = (sh2.clone(), m.clone());
                    async move { forward_rpc(&sh, &m, args).await }
                })?;
            }
            // After the rpc methods: the catch-all below must not shadow them. `ctx.route` / `ctx.hook` check
            // `route:api` / `route:hook` again, as for a WASM plugin.
            let g = &sh.manifest.grants;
            if g.has(&Permission::Route {
                route: RouteKind::Api,
            }) {
                ctx.route(catch_all(sh.clone(), RouteKind::Api))?;
            }
            if g.has(&Permission::Route {
                route: RouteKind::Hook,
            }) {
                ctx.hook(
                    catch_all(sh.clone(), RouteKind::Hook),
                    HookLimits::default(),
                )?;
            }
            if let Origin::Command { dir, argv } = &sh.origin {
                start_command(&ctx, &sh, dir, argv)?;
            }
            Ok(())
        })
    }
}

fn state(sh: &Shared) -> anyhow::Result<Arc<AppState>> {
    sh.cell.get()
}

/// The HMAC key of pushes: the hex sha256 of the plugin's current token.
async fn push(sh: &Shared, body: &Value) -> anyhow::Result<Value> {
    let Some(url) = &sh.webhook else {
        anyhow::bail!(KernelError::Unavailable(
            "the process has no webhook".into()
        ));
    };
    let s = state(sh)?;
    let key = s
        .plug
        .process
        .token_hash(&sh.manifest.id)
        .ok_or_else(|| KernelError::Unavailable("the process has no token".into()))?;
    let bytes = serde_json::to_vec(body)?;
    let mut mac = hmac::Hmac::<Sha256>::new_from_slice(key.as_bytes())?;
    mac.update(&bytes);
    let sig = hex::encode(mac.finalize().into_bytes());
    let mut res = s
        .plug
        .process
        .http
        .post(url)
        .header("content-type", "application/json")
        .header("x-sealpilot-signature", format!("sha256={sig}"))
        .header("x-sealpilot-plugin", &sh.manifest.id)
        .body(bytes)
        .send()
        .await
        .map_err(|e| KernelError::Unavailable(format!("webhook: {e}")))?;
    let status = res.status();
    if !status.is_success() {
        anyhow::bail!(KernelError::Unavailable(format!(
            "webhook answered {status}"
        )));
    }
    let too_large = || KernelError::RateLimited("webhook reply is too large".into());
    if res
        .content_length()
        .is_some_and(|n| n > MAX_RPC_BYTES as u64)
    {
        anyhow::bail!(too_large());
    }
    // Read at most MAX_RPC_BYTES, whatever the process claims.
    let mut text = Vec::new();
    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|e| KernelError::Unavailable(format!("webhook: {e}")))?
    {
        if text.len() + chunk.len() > MAX_RPC_BYTES {
            anyhow::bail!(too_large());
        }
        text.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&text).unwrap_or(Value::Null))
}

fn catch_all(sh: Arc<Shared>, kind: RouteKind) -> axum::Router {
    axum::Router::new().fallback(move |req: axum::extract::Request| {
        let sh = sh.clone();
        async move { forward_route(&sh, kind, req).await }
    })
}

fn route_error(status: StatusCode, msg: impl Into<String>) -> axum::response::Response {
    use axum::response::IntoResponse;
    (status, axum::Json(json!({"error": msg.into()}))).into_response()
}

/// The JSON-RPC request a route is forwarded as. The kernel has already checked the session (api) or the hook
/// token, body cap and rate (hook), and removed the `Cookie` and `Authorization` headers (and the `token` query
/// parameter of a hook).
fn route_request(kind: RouteKind, parts: &axum::http::request::Parts, body: &[u8]) -> Value {
    let headers: Vec<(&str, &str)> = parts
        .headers
        .iter()
        .filter_map(|(k, v)| Some((k.as_str(), v.to_str().ok()?)))
        .collect();
    let mut params = json!({
        "route": match kind { RouteKind::Api => "api", RouteKind::Hook => "hook" },
        "method": parts.method.as_str(),
        "path": parts.uri.path(),
        "query": parts.uri.query(),
        "headers": headers,
    });
    match std::str::from_utf8(body) {
        Ok(t) => params["body"] = json!(t),
        Err(_) => params["body_base64"] = json!(b64(body)),
    }
    json!({"jsonrpc": "2.0", "id": 1, "method": "route.handle", "params": params})
}

/// The process's `route.handle` reply as an HTTP response. Headers the app's origin owns (cookies, CSP, CORS)
/// and hop-by-hop headers are dropped, as for a WASM plugin.
fn route_response(reply: &Value) -> axum::response::Response {
    use axum::http::{HeaderName, HeaderValue};
    if let Some(e) = reply.get("error") {
        let msg = e["message"].as_str().unwrap_or("error").to_string();
        let status = match e["code"].as_i64() {
            Some(code::METHOD_NOT_FOUND) | Some(code::NOT_FOUND) => StatusCode::NOT_FOUND,
            Some(code::INVALID_PARAMS) | Some(code::INVALID_REQUEST) => StatusCode::BAD_REQUEST,
            Some(code::DENIED) => StatusCode::FORBIDDEN,
            Some(code::LIMIT) => StatusCode::TOO_MANY_REQUESTS,
            Some(code::UNAVAILABLE) => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::BAD_GATEWAY,
        };
        return route_error(status, msg);
    }
    let Some(r) = reply.get("result").filter(|r| r.is_object()) else {
        return route_error(StatusCode::BAD_GATEWAY, "the process gave no route result");
    };
    let status = match r.get("status") {
        None | Some(Value::Null) => StatusCode::OK,
        Some(v) => match v
            .as_u64()
            .filter(|s| (200..=599).contains(s))
            .and_then(|s| StatusCode::from_u16(s as u16).ok())
        {
            Some(s) => s,
            None => return route_error(StatusCode::BAD_GATEWAY, "the process gave a bad status"),
        },
    };
    let body = match (r.get("body"), r.get("body_base64")) {
        (Some(Value::String(t)), None) => t.clone().into_bytes(),
        (None, Some(Value::String(b))) => match unb64(b) {
            Ok(b) => b,
            Err(_) => return route_error(StatusCode::BAD_GATEWAY, "body_base64 is not base64"),
        },
        (None, None) => Vec::new(),
        (Some(Value::Null), None) | (None, Some(Value::Null)) => Vec::new(),
        _ => {
            return route_error(
                StatusCode::BAD_GATEWAY,
                "the process gave body or body_base64, as a string",
            )
        }
    };
    let mut res = axum::response::Response::new(axum::body::Body::from(body));
    *res.status_mut() = status;
    for pair in r["headers"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let (Some(k), Some(v)) = (pair[0].as_str(), pair[1].as_str()) else {
            continue;
        };
        let lk = k.to_ascii_lowercase();
        if lk == "set-cookie"
            || lk.starts_with("content-security")
            || lk.starts_with("access-control")
            || matches!(
                lk.as_str(),
                "connection"
                    | "keep-alive"
                    | "transfer-encoding"
                    | "upgrade"
                    | "content-length"
                    | "trailer"
                    | "te"
                    | "proxy-authenticate"
            )
        {
            continue;
        }
        if let (Ok(k), Ok(v)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            res.headers_mut().append(k, v);
        }
    }
    res
}

/// One request to the plugin's `/api/p/<id>/*` or `/hook/<id>/*`, forwarded to the process.
async fn forward_route(
    sh: &Shared,
    kind: RouteKind,
    req: axum::extract::Request,
) -> axum::response::Response {
    let (parts, body) = req.into_parts();
    let body = match axum::body::to_bytes(body, MAX_ROUTE_BODY).await {
        Ok(b) => b,
        Err(_) => return route_error(StatusCode::PAYLOAD_TOO_LARGE, "body too large"),
    };
    if sh.webhook.is_none() {
        return route_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "the process has no webhook to forward this route to",
        );
    }
    let rpc = route_request(kind, &parts, &body);
    match push(sh, &rpc).await {
        Ok(reply) => route_response(&reply),
        Err(e) => {
            tracing::warn!(plugin = %sh.manifest.id, "route forward: {e:#}");
            route_error(StatusCode::BAD_GATEWAY, "the process did not answer")
        }
    }
}

/// A browser rpc call, forwarded to the process as `rpc.<method>`.
async fn forward_rpc(sh: &Shared, method: &str, args: Value) -> Result<Value> {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": format!("rpc.{method}"), "params": args});
    let reply = push(sh, &req).await?;
    if let Some(e) = reply.get("error") {
        let msg = e["message"].as_str().unwrap_or("error").to_string();
        return Err(match e["code"].as_i64() {
            Some(-32602) => KernelError::InvalidConfig(vec![msg]).into(),
            Some(-32601) => KernelError::Unavailable(format!("rpc {method}")).into(),
            _ => anyhow::anyhow!(msg),
        });
    }
    Ok(reply.get("result").cloned().unwrap_or(Value::Null))
}

/// Starts the command with a fresh token, stops it with the plugin. Its output goes to the log.
fn start_command(ctx: &Ctx, sh: &Arc<Shared>, dir: &Path, argv: &[String]) -> Result<()> {
    let s = state(sh)?;
    let id = sh.manifest.id.clone();
    let token = new_token();
    s.plug.process.set_token_hash(&id, Some(hash_token(&token)));
    let mut cmd = tokio::process::Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(dir)
        // Nothing of the app's environment (it may hold the master key).
        .env_clear()
        .env(
            "PATH",
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()),
        )
        .env("LANG", "C.UTF-8")
        .env("SEALPILOT_PLUGIN_ID", &id)
        .env("SEALPILOT_RPC_URL", s.plug.process.rpc_url(&id))
        .env("SEALPILOT_TOKEN", &token)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(w) = &sh.webhook {
        cmd.env("SEALPILOT_WEBHOOK_URL", w);
    }
    if let Ok(home) = std::env::var("HOME") {
        cmd.env("HOME", home);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| KernelError::Unavailable(format!("starting {}: {e}", argv[0])))?;
    if let Some(o) = child.stdout.take() {
        log_lines(ctx, &id, o, false);
    }
    if let Some(e) = child.stderr.take() {
        log_lines(ctx, &id, e, true);
    }
    let child = Arc::new(tokio::sync::Mutex::new(Some(child)));
    {
        let (child, id2) = (child.clone(), id.clone());
        ctx.effect(
            || Ok(()),
            move |()| {
                let killed = match child.try_lock() {
                    Ok(mut g) => {
                        if let Some(mut c) = g.take() {
                            let _ = c.start_kill();
                        }
                        true
                    }
                    Err(_) => false,
                };
                // The exit watcher holds it for a moment: kill right after.
                if !killed {
                    if let Ok(h) = tokio::runtime::Handle::try_current() {
                        h.spawn(async move {
                            if let Some(mut c) = child.lock().await.take() {
                                let _ = c.start_kill();
                            }
                        });
                    }
                }
                tracing::info!(plugin = %id2, "process stopped");
            },
        )?;
    }
    // Report an early exit.
    let id2 = id.clone();
    ctx.spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let mut g = child.lock().await;
            let Some(c) = g.as_mut() else { return };
            match c.try_wait() {
                Ok(Some(st)) => {
                    tracing::warn!(plugin = %id2, "process exited: {st}");
                    g.take();
                    return;
                }
                Ok(None) => {}
                Err(_) => return,
            }
        }
    });
    tracing::info!(plugin = %id, cmd = %argv[0], "process started");
    Ok(())
}

fn log_lines(
    ctx: &Ctx,
    id: &str,
    r: impl tokio::io::AsyncRead + Unpin + Send + 'static,
    stderr: bool,
) {
    use tokio::io::AsyncBufReadExt;
    let id = id.to_string();
    ctx.spawn(async move {
        let mut lines = tokio::io::BufReader::new(r).lines();
        let mut n = 0u32;
        while let Ok(Some(mut l)) = lines.next_line().await {
            n += 1;
            if n > 10_000 {
                continue;
            }
            l.truncate(l.floor_char_boundary(4096));
            if stderr {
                tracing::warn!(plugin = %id, "{l}");
            } else {
                tracing::info!(plugin = %id, "{l}");
            }
        }
    });
}

// ---- JSON-RPC ------------------------------------------------------------------------------------------------

/// JSON-RPC error codes.
pub mod code {
    pub const PARSE: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL: i64 = -32603;
    pub const DENIED: i64 = -32001;
    pub const LIMIT: i64 = -32002;
    pub const UNAVAILABLE: i64 = -32003;
    pub const NOT_FOUND: i64 = -32004;
}

#[derive(Debug)]
struct RpcError {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> RpcError {
        RpcError {
            code,
            message: message.into(),
            data: None,
        }
    }

    fn json(&self) -> Value {
        let mut e = json!({"code": self.code, "message": self.message});
        if let Some(d) = &self.data {
            e["data"] = d.clone();
        }
        e
    }
}

impl From<PluginError> for RpcError {
    fn from(e: PluginError) -> Self {
        match e {
            PluginError::Denied(m) => RpcError::new(code::DENIED, m),
            PluginError::Invalid(m) => RpcError::new(code::INVALID_PARAMS, m),
            PluginError::NotFound(m) => RpcError::new(code::NOT_FOUND, m),
            PluginError::Limit(m) => RpcError::new(code::LIMIT, m),
            PluginError::Unavailable(m) => RpcError::new(code::UNAVAILABLE, m),
            PluginError::Internal(m) => RpcError::new(code::INTERNAL, m),
        }
    }
}

/// The context of one call: the plugin's grants, limits and the host facilities.
struct Caller<'a> {
    id: &'a str,
    grants: &'a WGrants,
    limits: &'a Limits,
    api: &'a KernelHostApi,
    ctx: Ctx,
}

impl Caller<'_> {
    /// A failed shared check: a denial is also written to the audit log.
    fn check<T>(&self, r: std::result::Result<T, Check>) -> std::result::Result<T, RpcError> {
        match r {
            Ok(v) => Ok(v),
            Err(Check::Denied { needed, action }) => {
                self.ctx
                    .audit()
                    .record(&format!("denied {action} (needs {needed})"), false);
                tracing::warn!(plugin = %self.id, %needed, %action, "process call denied");
                Err(RpcError {
                    code: code::DENIED,
                    message: format!("not allowed: {action} needs {needed}"),
                    data: Some(json!({"needed": needed, "action": action})),
                })
            }
            Err(Check::Refused(e)) => Err(e.into()),
        }
    }
}

fn params<T: serde::de::DeserializeOwned>(v: Value) -> std::result::Result<T, RpcError> {
    serde_json::from_value(if v.is_null() { json!({}) } else { v })
        .map_err(|e| RpcError::new(code::INVALID_PARAMS, e.to_string()))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FilterP {
    #[serde(default)]
    accounts: Vec<String>,
    inst: Option<String>,
    base: Option<String>,
    dir: Option<String>,
    from_ms: Option<i64>,
    to_ms: Option<i64>,
    limit: Option<u32>,
}

impl FilterP {
    fn into_filter(self) -> std::result::Result<TradeFilter, RpcError> {
        Ok(TradeFilter {
            accounts: self.accounts,
            inst: self.inst,
            base: self.base,
            dir: match self.dir.as_deref() {
                None => None,
                Some("long") => Some(WDir::Long),
                Some("short") => Some(WDir::Short),
                Some(d) => {
                    return Err(RpcError::new(
                        code::INVALID_PARAMS,
                        format!("dir must be long or short, not {d}"),
                    ))
                }
            },
            from_ms: self.from_ms,
            to_ms: self.to_ms,
            limit: self.limit,
        })
    }
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn unb64(s: &str) -> std::result::Result<Vec<u8>, RpcError> {
    base64::engine::general_purpose::STANDARD
        .decode(s)
        .map_err(|_| RpcError::new(code::INVALID_PARAMS, "not base64"))
}

async fn dispatch(c: &Caller<'_>, method: &str, p: Value) -> std::result::Result<Value, RpcError> {
    let id = c.id;
    let api = c.api;
    match method {
        "plugin.info" => {
            let m = c.ctx.manifest();
            Ok(json!({
                "id": m.id,
                "version": m.version,
                "permissions": m.grants.iter().map(|g| g.to_string()).collect::<Vec<_>>(),
                "listen": m.events.listen.iter().map(|e| format!("{}@{}", e.name, e.version)).collect::<Vec<_>>(),
                "emit": m.events.emit.iter().map(|e| format!("{}@{}", e.name, e.version)).collect::<Vec<_>>(),
            }))
        }
        "log" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                level: Option<String>,
                message: String,
            }
            let P { level, mut message } = params(p)?;
            let level = match level.as_deref().unwrap_or("info") {
                "trace" => LogLevel::Trace,
                "debug" => LogLevel::Debug,
                "info" => LogLevel::Info,
                "warn" => LogLevel::Warn,
                "error" => LogLevel::Error,
                other => {
                    return Err(RpcError::new(
                        code::INVALID_PARAMS,
                        format!("unknown level {other}"),
                    ))
                }
            };
            message.truncate(message.floor_char_boundary(c.limits.max_log_bytes));
            let message: String = message
                .chars()
                .map(|ch| {
                    if ch.is_control() && ch != '\t' {
                        ' '
                    } else {
                        ch
                    }
                })
                .collect();
            api.log(id, level, &message).await;
            Ok(Value::Null)
        }
        "clock.now" => Ok(json!(api.now_ms())),
        "kv.get" | "kv.set" | "kv.remove" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                key: String,
                #[serde(default)]
                value: Option<String>,
            }
            let P { key, value } = params(p)?;
            checks::kv_key(c.limits, &key)?;
            match method {
                "kv.get" => {
                    let v = api.kv_get(id, &key).await?;
                    Ok(match v {
                        Some(b) => match String::from_utf8(b) {
                            Ok(t) => json!(t),
                            Err(e) => json!({"base64": b64(e.as_bytes())}),
                        },
                        None => Value::Null,
                    })
                }
                "kv.set" => {
                    let v = value
                        .ok_or_else(|| RpcError::new(code::INVALID_PARAMS, "value is required"))?;
                    checks::kv_value(c.limits, v.len())?;
                    api.kv_set(id, &key, v.into_bytes()).await?;
                    Ok(Value::Null)
                }
                _ => {
                    api.kv_remove(id, &key).await?;
                    Ok(Value::Null)
                }
            }
        }
        "kv.list" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                #[serde(default)]
                prefix: String,
            }
            let P { prefix } = params(p)?;
            if prefix.len() > c.limits.max_kv_key_bytes {
                return Err(RpcError::new(
                    code::LIMIT,
                    "prefix is longer than a key may be",
                ));
            }
            Ok(json!(api.kv_list(id, &prefix).await?))
        }
        "trades.query" | "trades.fills" => {
            let f: FilterP = params(p)?;
            let (scope, filter) = c.check(checks::trade_filter(
                c.grants,
                c.limits,
                f.into_filter()?,
                method,
            ))?;
            let cap = filter.limit.unwrap_or(0) as usize;
            if method == "trades.query" {
                let mut rows = api.trades_query(id, &scope, filter).await?;
                rows.truncate(cap);
                Ok(Value::Array(rows.into_iter().map(|t| json!({
                    "account": t.account, "key": t.key, "inst": t.inst, "base": t.base,
                    "dir": if t.dir == WDir::Long { "long" } else { "short" },
                    "opened_ms": t.opened_ms, "closed_ms": t.closed_ms,
                    "entry_px": t.entry_px, "exit_px": t.exit_px, "max_qty": t.max_qty,
                    "notional": t.notional, "gross": t.gross, "fee": t.fee, "funding": t.funding,
                    "net": t.net, "liquidated": t.liquidated, "carried": t.carried, "leverage": t.leverage,
                })).collect()))
            } else {
                let mut rows = api.fills_query(id, &scope, filter).await?;
                rows.truncate(cap);
                Ok(Value::Array(
                    rows.into_iter()
                        .map(|f| {
                            json!({
                                "account": f.account, "inst": f.inst, "ts_ms": f.ts_ms,
                                "side": format!("{:?}", f.side).to_lowercase(),
                                "pos_side": format!("{:?}", f.pos_side).to_lowercase(),
                                "px": f.px, "qty": f.qty, "fee": f.fee, "realized": f.realized,
                                "maker": f.maker, "trade_id": f.trade_id, "order_id": f.order_id,
                            })
                        })
                        .collect(),
                ))
            }
        }
        "http.fetch" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                #[serde(default)]
                method: Option<String>,
                url: String,
                #[serde(default)]
                headers: Vec<(String, String)>,
                #[serde(default)]
                body: Option<String>,
                #[serde(default)]
                body_base64: Option<String>,
            }
            let p: P = params(p)?;
            let method = match p
                .method
                .as_deref()
                .unwrap_or("GET")
                .to_ascii_uppercase()
                .as_str()
            {
                "GET" => Method::Get,
                "HEAD" => Method::Head,
                "POST" => Method::Post,
                "PUT" => Method::Put,
                "PATCH" => Method::Patch,
                "DELETE" => Method::Delete,
                m => return Err(RpcError::new(code::INVALID_PARAMS, format!("method {m}"))),
            };
            let body = match (p.body, p.body_base64) {
                (Some(_), Some(_)) => {
                    return Err(RpcError::new(
                        code::INVALID_PARAMS,
                        "body or body_base64, not both",
                    ))
                }
                (Some(b), None) => b.into_bytes(),
                (None, Some(b)) => unb64(&b)?,
                (None, None) => Vec::new(),
            };
            let req = HttpRequest {
                method,
                url: p.url,
                headers: p.headers,
                body,
            };
            let req = c.check(checks::http_request(c.grants, c.limits, req))?;
            let max = c.limits.max_http_body_bytes;
            let r = api.http_fetch(id, req, max).await?;
            if r.body.len() > max {
                return Err(RpcError::new(
                    code::LIMIT,
                    format!("response body is over {max} bytes"),
                ));
            }
            let body = match String::from_utf8(r.body) {
                Ok(t) => json!({"body": t}),
                Err(e) => json!({"body_base64": b64(e.as_bytes())}),
            };
            let mut out = json!({"status": r.status, "headers": r.headers});
            if let (Some(o), Some(b)) = (out.as_object_mut(), body.as_object()) {
                o.extend(b.clone());
            }
            Ok(out)
        }
        "vault.sign" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                reference: String,
                #[serde(default)]
                hmac_sha256: Option<String>,
                #[serde(default)]
                ed25519: Option<String>,
                #[serde(default)]
                eip712: Option<Value>,
            }
            let p: P = params(p)?;
            c.check(checks::secret_reference(c.grants, &p.reference))?;
            let input = match (p.hmac_sha256, p.ed25519, p.eip712) {
                (Some(b), None, None) => SignInput::HmacSha256(unb64(&b)?),
                (None, Some(b), None) => SignInput::Ed25519(unb64(&b)?),
                (None, None, Some(d)) => SignInput::Eip712(d.to_string()),
                _ => {
                    return Err(RpcError::new(
                        code::INVALID_PARAMS,
                        "give exactly one of hmac_sha256, ed25519 (base64) or eip712",
                    ))
                }
            };
            let size = match &input {
                SignInput::HmacSha256(b) | SignInput::Ed25519(b) => b.len(),
                SignInput::Eip712(s) => s.len(),
            };
            if size > c.limits.max_http_body_bytes {
                return Err(RpcError::new(code::LIMIT, "signing input is too large"));
            }
            api.vault_open(id, &p.reference).await?;
            let sig = api.vault_sign(id, &p.reference, input).await?;
            Ok(json!({"signature": b64(&sig)}))
        }
        "llm.complete" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct M {
                role: String,
                content: String,
            }
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                messages: Vec<M>,
                #[serde(default)]
                max_tokens: Option<u32>,
                #[serde(default)]
                temperature: Option<f32>,
                #[serde(default)]
                purpose: String,
            }
            let p: P = params(p)?;
            let messages = p
                .messages
                .into_iter()
                .map(|m| {
                    Ok(LlmMessage {
                        role: match m.role.as_str() {
                            "system" => LlmRole::System,
                            "user" => LlmRole::User,
                            "assistant" => LlmRole::Assistant,
                            r => {
                                return Err(RpcError::new(
                                    code::INVALID_PARAMS,
                                    format!("role {r}"),
                                ))
                            }
                        },
                        content: m.content,
                    })
                })
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let req = LlmRequest {
                messages,
                max_tokens: p.max_tokens,
                temperature: p.temperature,
                purpose: p.purpose,
            };
            c.check(checks::llm_request(c.grants, c.limits, &req))?;
            let r = api.llm_complete(id, req).await?;
            Ok(
                json!({"text": r.text, "model": r.model, "input_tokens": r.input_tokens, "output_tokens": r.output_tokens}),
            )
        }
        "notify.send" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                title: String,
                #[serde(default)]
                body: String,
                #[serde(default)]
                severity: Option<String>,
                #[serde(default)]
                link: Option<String>,
                #[serde(default)]
                tag: Option<String>,
            }
            let p: P = params(p)?;
            let n = WNotification {
                title: p.title,
                body: p.body,
                severity: match p.severity.as_deref().unwrap_or("info") {
                    "info" => Severity::Info,
                    "warn" => Severity::Warn,
                    "critical" => Severity::Critical,
                    s => return Err(RpcError::new(code::INVALID_PARAMS, format!("severity {s}"))),
                },
                link: p.link,
                tag: p.tag,
            };
            c.check(checks::notification(c.grants, &n))?;
            api.notify_send(id, n).await?;
            Ok(Value::Null)
        }
        "events.emit" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                name: String,
                version: u32,
                payload: Value,
            }
            let p: P = params(p)?;
            let payload = p.payload.to_string();
            c.check(checks::emit(
                c.grants,
                c.limits,
                &p.name,
                p.version,
                payload.len(),
            ))?;
            api.events_emit(
                id,
                EventEnvelope {
                    name: p.name,
                    version: p.version,
                    seq: None,
                    ts_ms: api.now_ms(),
                    payload,
                },
            )
            .await?;
            Ok(Value::Null)
        }
        _ => Err(RpcError::new(
            code::METHOD_NOT_FOUND,
            format!("no method {method}"),
        )),
    }
}

async fn one(s: &AppState, id: &str, grants: &WGrants, ctx: &Ctx, req: Value) -> Option<Value> {
    let rid = req.get("id").cloned();
    let reply = |r: std::result::Result<Value, RpcError>| -> Option<Value> {
        // A notification (no id) gets no answer.
        let rid = rid.clone()?;
        Some(match r {
            Ok(v) => json!({"jsonrpc": "2.0", "id": rid, "result": v}),
            Err(e) => json!({"jsonrpc": "2.0", "id": rid, "error": e.json()}),
        })
    };
    let valid_id = matches!(
        rid,
        None | Some(Value::String(_)) | Some(Value::Number(_)) | Some(Value::Null)
    );
    let (Some("2.0"), Some(method), true) = (
        req.get("jsonrpc").and_then(Value::as_str),
        req.get("method").and_then(Value::as_str),
        valid_id,
    ) else {
        return Some(
            json!({"jsonrpc": "2.0", "id": rid.unwrap_or(Value::Null), "error": RpcError::new(code::INVALID_REQUEST, "not a JSON-RPC 2.0 request").json()}),
        );
    };
    if !s.plug.process.rate_ok(id) {
        return reply(Err(RpcError::new(
            code::LIMIT,
            format!("more than {RATE_PER_MINUTE} calls a minute"),
        )));
    }
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    let api = KernelHostApi::new(s.plug.wasm.ctxs.clone());
    let limits = Limits::default();
    let caller = Caller {
        id,
        grants,
        limits: &limits,
        api: &api,
        ctx: ctx.clone(),
    };
    reply(dispatch(&caller, method, params).await)
}

/// `POST /api/kernel/process/<id>/rpc`. Returns the HTTP status and the JSON-RPC reply (or batch).
pub async fn handle(
    s: &AppState,
    id: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> (StatusCode, Value) {
    let unauthorized = || {
        (
            StatusCode::UNAUTHORIZED,
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": code::DENIED, "message": "bad or missing token"}}),
        )
    };
    let Some(loaded) = s.plug.process.find(id) else {
        return unauthorized();
    };
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);
    if !token.is_some_and(|t| s.plug.process.check_token(&loaded.id, t)) {
        tracing::warn!(plugin = %id, "process call with a bad token");
        return unauthorized();
    }
    let Some(ctx) = lock(&s.plug.wasm.ctxs).get(id).cloned() else {
        return (
            StatusCode::CONFLICT,
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": code::UNAVAILABLE, "message": "the plugin is not running; enable it first"}}),
        );
    };
    let grants = wasm_grants(ctx.manifest());
    let req: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::OK,
                json!({"jsonrpc": "2.0", "id": null, "error": RpcError::new(code::PARSE, e.to_string()).json()}),
            )
        }
    };
    match req {
        Value::Array(items) => {
            if items.is_empty() || items.len() > MAX_BATCH {
                return (
                    StatusCode::OK,
                    json!({"jsonrpc": "2.0", "id": null, "error": RpcError::new(code::INVALID_REQUEST, format!("a batch holds 1 to {MAX_BATCH} requests")).json()}),
                );
            }
            let mut out = Vec::new();
            for r in items {
                if let Some(v) = one(s, id, &grants, &ctx, r).await {
                    out.push(v);
                }
            }
            if out.is_empty() {
                (StatusCode::NO_CONTENT, Value::Null)
            } else {
                (StatusCode::OK, Value::Array(out))
            }
        }
        r => match one(s, id, &grants, &ctx, r).await {
            Some(v) => (StatusCode::OK, v),
            None => (StatusCode::NO_CONTENT, Value::Null),
        },
    }
}

/// For the page: process plugins, their origin and token state.
pub async fn describe(s: &AppState) -> Value {
    let regs = registry(s).await;
    let list: Vec<Value> = s
        .plug
        .process
        .loaded()
        .into_iter()
        .map(|l| {
            let reg = regs.iter().find(|r| r.id == l.id);
            json!({
                "id": l.id,
                "origin": match &l.origin { Origin::Url => "url", Origin::Command { .. } => "command" },
                "command": match &l.origin { Origin::Command { argv, .. } => Some(argv.join(" ")), Origin::Url => None },
                "webhook": l.webhook,
                "token_set": s.plug.process.token_hash(&l.id).is_some(),
                "token_issued_at": reg.and_then(|r| r.token_issued_at.clone()),
                "rpc_url": s.plug.process.rpc_url(&l.id),
            })
        })
        .collect();
    json!({
        "processes": list,
        "registered": regs.iter().map(|r| &r.id).collect::<Vec<_>>(),
        "command_dir": s.plug.dir.join("process").display().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhooks_are_loopback_ip_literals() {
        assert!(valid_webhook("http://127.0.0.1:8765/hook").is_ok());
        assert!(valid_webhook("http://[::1]:8765/").is_ok());
        assert!(valid_webhook("http://localhost:8765/").is_err());
        assert!(valid_webhook("http://10.0.0.2/").is_err());
        assert!(valid_webhook("http://example.com/").is_err());
        assert!(valid_webhook("http://u:p@127.0.0.1/").is_err());
        assert!(valid_webhook("file:///tmp/x").is_err());
    }

    #[test]
    fn tokens_are_compared_by_hash() {
        let p = Processes::default();
        let t = new_token();
        assert!(t.starts_with("spp_") && t.len() > 40);
        p.set_token_hash("a.b", Some(hash_token(&t)));
        assert!(p.check_token("a.b", &t));
        assert!(!p.check_token("a.b", "spp_wrong"));
        assert!(!p.check_token("c.d", &t));
        p.set_token_hash("a.b", None);
        assert!(!p.check_token("a.b", &t));
    }
}
