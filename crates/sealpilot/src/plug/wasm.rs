//! WASM plugins (developer mode) and the kernel side of the WASM host imports.
//!
//! Developer mode (`settings.plugins_dev_mode`, off by default) loads unsigned plugins from
//! `<data dir>/plugins/dev/`:
//! - a directory holding `plugin.toml`, one `.wasm` component and optionally `client.js` (+ assets);
//! - or a `<name>.wasm` file with a `<name>.toml` manifest next to it.
//!
//! Each is registered with trust tier `Developer` and wrapped in [`WasmPlugin`], which mounts its routes and
//! hooks, `[client] remote` rpc methods and event listeners, and forwards them to [`WasmHost::run`]. The host
//! imports go through [`KernelHostApi`], which uses the plugin's own `Ctx`: grants, the trade filter, label masking,
//! egress checks (DNS answers must be public addresses, redirects are not followed), the vault, the LLM
//! gateway's privacy filter, notification limits and event rules all apply exactly as for built-ins.
//!
//! Signed `.spx` packages are verified and unpacked by [`super::install`], which registers them here through
//! [`register_package`] (trust from the signer) and records them as [`Source::Package`]: they stay loaded when
//! developer mode is turned off, and only their `client/` files are served.
//!
//! Before the component is loaded, `apply` runs the plugin's `[storage]` migrations under its table namespace
//! (`ctx.db().migrate`), and refuses to start a plugin [`super::install`] has blocked (revoked).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use sealpilot_kernel::events::LlmMessage;
use sealpilot_kernel::{
    BoxFuture, Ctx, EgressRequest, HookLimits, Kernel, KernelError, Manifest, Migration,
    Notification, NotifyLevel, Plugin, PluginKind, Result, SecretRef, TradeQuery, Trust,
};
use sealpilot_wasm_host::{
    bindings::sealpilot::plugin::types::{Dir as WDir, PosSide, Side as WSide},
    Call, Completion, EventEnvelope, Fill as WFill, Grants as WGrants, HostApi, HostConfig,
    HttpRequest, HttpResponse, LlmRequest, LlmRole, LogLevel, Method,
    Notification as WNotification, PluginError, PluginSpec, Reply, RouteKind, SignInput,
    Trade as WTrade, TradeFilter, TradeScope, WasmHost, World,
};
use serde_json::{json, Value};

use crate::AppState;

const DEV_MODE_KEY: &str = "plugins_dev_mode";

/// Whether developer mode is on.
pub async fn dev_mode(s: &AppState) -> bool {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
        .bind(DEV_MODE_KEY)
        .fetch_optional(&s.db)
        .await
        .ok()
        .flatten()
        .is_some_and(|v| v == "true")
}

pub async fn set_dev_mode(s: &AppState, on: bool) -> anyhow::Result<()> {
    sqlx::query("INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(DEV_MODE_KEY)
        .bind(if on { "true" } else { "false" })
        .execute(&s.db)
        .await?;
    Ok(())
}

/// Where a WASM plugin came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The developer directory (unsigned, developer mode only).
    Dev,
    /// A verified `.spx` package (`<data dir>/plugins/installed/<id>/<version>/`).
    Package,
}

/// One loaded WASM plugin.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub id: String,
    pub dir: PathBuf,
    pub trust: Trust,
    pub source: Source,
    /// The browser bundle, relative to `dir` (`client.js` in the developer directory, `client/index.js` in a
    /// package), when the plugin has one.
    pub client: Option<String>,
}

impl Loaded {
    /// Whether `file` (relative to `dir`) may be served to the browser.
    pub fn serves(&self, file: &str) -> bool {
        if file.ends_with(".wasm") || file.ends_with(".toml") {
            return false;
        }
        match self.source {
            Source::Dev => true,
            // Only the browser part, never the package, its signature or the migrations.
            Source::Package => file.starts_with("client/"),
        }
    }
}

/// The WASM host and the plugins loaded into it.
pub struct DevPlugins {
    pub dir: PathBuf,
    host: OnceLock<Arc<WasmHost>>,
    /// The running plugins' contexts, by id: WASM and process plugins.
    pub(crate) ctxs: Arc<Mutex<HashMap<String, Ctx>>>,
    loaded: Mutex<Vec<Loaded>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl DevPlugins {
    pub fn new(dir: PathBuf) -> DevPlugins {
        DevPlugins {
            dir,
            host: OnceLock::new(),
            ctxs: Arc::default(),
            loaded: Mutex::default(),
        }
    }

    fn host(&self) -> anyhow::Result<Arc<WasmHost>> {
        if let Some(h) = self.host.get() {
            return Ok(h.clone());
        }
        let api = Arc::new(KernelHostApi {
            ctxs: self.ctxs.clone(),
        });
        let cfg = HostConfig {
            cache: sealpilot_wasm_host::CompileCache::Disabled,
            ..HostConfig::default()
        };
        let h = Arc::new(WasmHost::new(cfg, api)?);
        Ok(self.host.get_or_init(|| h).clone())
    }

    /// The WASM plugins loaded now.
    pub fn loaded(&self) -> Vec<Loaded> {
        lock(&self.loaded).clone()
    }

    pub fn find(&self, id: &str) -> Option<Loaded> {
        lock(&self.loaded).iter().find(|l| l.id == id).cloned()
    }

    /// Loads every plugin in the developer directory that is not loaded yet. Errors of one plugin are logged
    /// and do not stop the others.
    pub async fn load_all(&self, s: &AppState) -> anyhow::Result<Vec<String>> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return Ok(out);
        };
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entries.sort();
        for p in entries {
            let r = if p.is_dir() {
                register_dir(s, &p, Trust::Developer).await
            } else if p.extension().is_some_and(|e| e == "wasm") {
                register_file(s, &p, &p.with_extension("toml")).await
            } else {
                continue;
            };
            match r {
                Ok(id) => out.push(id),
                Err(e) => tracing::warn!("developer plugin {}: {e:#}", p.display()),
            }
        }
        Ok(out)
    }

    /// Forgets a loaded plugin (after the kernel unregistered it) and drops it from the host.
    pub fn forget(&self, id: &str) {
        lock(&self.loaded).retain(|l| l.id != id);
        if let Some(h) = self.host.get() {
            h.unload(id);
        }
    }

    /// Unregisters every developer-directory plugin (their saved state and data stay). Installed packages stay.
    pub async fn unload_all(&self, kernel: &Kernel) {
        let dev: Vec<Loaded> = {
            let mut l = lock(&self.loaded);
            let (dev, keep) = l.drain(..).partition(|x| x.source == Source::Dev);
            *l = keep;
            dev
        };
        for d in dev {
            if let Err(e) = kernel.uninstall(&d.id, false).await {
                tracing::warn!(plugin = %d.id, "unloading: {e:#}");
            }
            if let Some(h) = self.host.get() {
                h.unload(&d.id);
            }
        }
    }
}

/// Registers the developer-directory plugin in `dir` (`plugin.toml` and one `.wasm`).
pub async fn register_dir(s: &AppState, dir: &Path, trust: Trust) -> anyhow::Result<String> {
    let mut wasm: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "wasm"))
        .collect();
    wasm.sort();
    let [component] = wasm.as_slice() else {
        anyhow::bail!("expected exactly one .wasm file in {}", dir.display());
    };
    register_files(s, component, &dir.join("plugin.toml"), dir, trust).await
}

async fn register_file(s: &AppState, wasm: &Path, manifest: &Path) -> anyhow::Result<String> {
    let dir = wasm.parent().unwrap_or(Path::new(".")).to_path_buf();
    register_files(s, wasm, manifest, &dir, Trust::Developer).await
}

async fn register_files(
    s: &AppState,
    wasm: &Path,
    manifest: &Path,
    dir: &Path,
    trust: Trust,
) -> anyhow::Result<String> {
    let src = std::fs::read_to_string(manifest)
        .map_err(|e| anyhow::anyhow!("{}: {e}", manifest.display()))?;
    let m = Manifest::parse(&src)?;
    let migrations = match &m.migrations {
        Some(rel) if dir.join(rel).is_dir() => Migration::load_dir(&dir.join(rel))?,
        _ => Vec::new(),
    };
    let client = (m.client_entry.is_some() && dir.join("client.js").is_file())
        .then(|| "client.js".to_string());
    let bytes = std::fs::read(wasm)?;
    register(
        s,
        Parts {
            manifest: m,
            wasm: bytes,
            migrations,
            dir: dir.to_path_buf(),
            trust,
            source: Source::Dev,
            client,
        },
    )
    .await
}

/// Registers a verified package from its files (`plugin.toml`, `plugin.wasm`, migrations, `client/`), unpacked
/// in `dir`. The bytes registered are the verified ones, not re-read from disk.
pub async fn register_package(
    s: &AppState,
    files: &sp_plugin::spx::Files,
    dir: &Path,
    trust: Trust,
) -> anyhow::Result<String> {
    let text = files
        .get(sp_plugin::spx::PLUGIN_TOML)
        .ok_or_else(|| anyhow::anyhow!("plugin.toml is missing"))?;
    let m = Manifest::parse(std::str::from_utf8(text)?)?;
    let wasm = files
        .get(sp_plugin::spx::PLUGIN_WASM)
        .ok_or_else(|| anyhow::anyhow!("plugin.wasm is missing"))?
        .clone();
    let mut migrations = Vec::new();
    if let Some(rel) = &m.migrations {
        let prefix = format!("{}/", rel.trim_end_matches('/'));
        for (path, sql) in files.range(prefix.clone()..) {
            let Some(file) = path.strip_prefix(&prefix) else {
                break;
            };
            let Some(stem) = file.strip_suffix(".sql") else {
                continue;
            };
            let (num, name) = stem.split_once('_').unwrap_or((stem, ""));
            let version: i64 = num
                .parse()
                .map_err(|_| anyhow::anyhow!("migration file {file}: expected NNNN_name.sql"))?;
            migrations.push(Migration::new(
                version,
                name,
                String::from_utf8(sql.clone())?,
            ));
        }
        migrations.sort_by_key(|m| m.version);
    }
    let client = (m.client_entry.is_some() && files.contains_key(sp_plugin::spx::CLIENT_ENTRY))
        .then(|| sp_plugin::spx::CLIENT_ENTRY.to_string());
    register(
        s,
        Parts {
            manifest: m,
            wasm,
            migrations,
            dir: dir.to_path_buf(),
            trust,
            source: Source::Package,
            client,
        },
    )
    .await
}

/// Everything [`register`] needs.
struct Parts {
    manifest: Manifest,
    wasm: Vec<u8>,
    migrations: Vec<Migration>,
    dir: PathBuf,
    trust: Trust,
    source: Source,
    client: Option<String>,
}

async fn register(s: &AppState, p: Parts) -> anyhow::Result<String> {
    let Parts {
        manifest: m,
        wasm: bytes,
        migrations,
        dir,
        trust,
        source,
        client,
    } = p;
    if m.kind != PluginKind::Wasm {
        anyhow::bail!("{}: kind must be \"wasm\"", m.id);
    }
    m.check_trust(trust)?;
    let plugins = &s.plug.wasm;
    if plugins.find(&m.id).is_some() || s.kernel.manifest(&m.id).is_some() {
        anyhow::bail!("{}: a plugin with this id is already loaded", m.id);
    }
    let report = sealpilot_wasm_host::inspect(&bytes)?;
    let world = match &m.world {
        Some(w) => World::ALL
            .into_iter()
            .find(|x| x.name() == w)
            .ok_or_else(|| anyhow::anyhow!("{}: unknown world {w}", m.id))?,
        None => report.world,
    };
    if world != report.world {
        anyhow::bail!(
            "{}: the manifest says world {} but the component is {}",
            m.id,
            world.name(),
            report.world.name()
        );
    }
    let host = plugins.host()?;
    let manifest = m.leak();
    let id = manifest.id.clone();
    let plugin = WasmPlugin {
        manifest,
        bytes: Arc::new(bytes),
        world,
        host,
        ctxs: plugins.ctxs.clone(),
        migrations: Arc::new(migrations),
        blocked: s.plug.install.blocked.clone(),
    };
    s.kernel.register(Box::new(plugin), trust).await?;
    lock(&plugins.loaded).push(Loaded {
        id: id.clone(),
        dir,
        trust,
        source,
        client: client.filter(|_| manifest.client_entry.is_some()),
    });
    tracing::info!(plugin = %id, trust = ?trust, source = ?source, "WASM plugin registered");
    Ok(id)
}

/// The kernel's view of a WASM component.
pub struct WasmPlugin {
    manifest: &'static Manifest,
    bytes: Arc<Vec<u8>>,
    world: World,
    host: Arc<WasmHost>,
    ctxs: Arc<Mutex<HashMap<String, Ctx>>>,
    migrations: Arc<Vec<Migration>>,
    /// Plugin ids that must not start (revoked packages).
    blocked: Arc<std::sync::RwLock<std::collections::HashSet<String>>>,
}

/// The manifest's grants in the WASM host's grammar. Anything it cannot express is left out (fewer rights).
pub(crate) fn wasm_grants(m: &Manifest) -> WGrants {
    let perms: Vec<String> = m
        .grants
        .iter()
        .map(|p| p.to_string())
        .filter(|p| match sealpilot_wasm_host::Permission::parse(p) {
            Ok(_) => true,
            Err(e) => {
                tracing::warn!(plugin = %m.id, "permission not passed to the WASM host: {e}");
                false
            }
        })
        .collect();
    let emit: Vec<String> = m
        .events
        .emit
        .iter()
        .map(|e| format!("{}@{}", e.name, e.version))
        .collect();
    WGrants::parse(&perms)
        .and_then(|g| g.with_emit(&emit))
        .unwrap_or_else(|e| {
            tracing::warn!(plugin = %m.id, "grants: {e}");
            WGrants::none()
        })
}

fn host_error(e: impl std::fmt::Display) -> Response {
    (
        StatusCode::BAD_GATEWAY,
        axum::Json(json!({"error": e.to_string()})),
    )
        .into_response()
}

fn method_of(m: &axum::http::Method) -> Option<Method> {
    Some(match m.as_str() {
        "GET" => Method::Get,
        "HEAD" => Method::Head,
        "POST" => Method::Post,
        "PUT" => Method::Put,
        "PATCH" => Method::Patch,
        "DELETE" => Method::Delete,
        _ => return None,
    })
}

/// Turns an axum request into a `routes.handle` call and its reply back.
async fn forward(host: Arc<WasmHost>, id: String, kind: RouteKind, req: Request<Body>) -> Response {
    let Some(method) = method_of(req.method()) else {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    };
    let url = req
        .uri()
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".into());
    let headers: Vec<(String, String)> = req
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();
    let body = match axum::body::to_bytes(req.into_body(), 1 << 20).await {
        Ok(b) => b.to_vec(),
        Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
    };
    let call = Call::Handle {
        route: kind,
        request: HttpRequest {
            method,
            url,
            headers,
            body,
        },
    };
    match host.run(&id, call).await {
        Ok(Reply::Response(r)) => {
            let mut res = Response::builder()
                .status(StatusCode::from_u16(r.status).unwrap_or(StatusCode::BAD_GATEWAY));
            for (k, v) in &r.headers {
                let lk = k.to_ascii_lowercase();
                // A plugin may not set cookies or security headers for the app's origin.
                if lk == "set-cookie"
                    || lk.starts_with("content-security")
                    || lk.starts_with("access-control")
                {
                    continue;
                }
                res = res.header(k, v);
            }
            res.body(Body::from(r.body))
                .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
        }
        Ok(_) => host_error("unexpected reply"),
        Err(e) => host_error(e),
    }
}

fn catch_all(host: Arc<WasmHost>, id: String, kind: RouteKind) -> Router {
    Router::new().fallback(move |req: Request<Body>| {
        let (host, id) = (host.clone(), id.clone());
        async move { forward(host, id, kind, req).await }
    })
}

impl Plugin for WasmPlugin {
    fn manifest(&self) -> &'static Manifest {
        self.manifest
    }

    fn apply<'a>(&'a self, ctx: Ctx, config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let id = self.manifest.id.clone();
            if self
                .blocked
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .contains(&id)
            {
                return Err(KernelError::Conflict(format!(
                    "{id} was revoked by the marketplace and cannot run"
                ))
                .into());
            }
            // The plugin's own tables first, under its namespace; a failing migration stops the start.
            if !self.migrations.is_empty() {
                ctx.db().migrate(&self.migrations).await?;
            }
            let spec = PluginSpec::new(&id)
                .grants(wasm_grants(self.manifest))
                .config(config.to_string())
                .world(self.world);
            self.host.unload(&id);
            lock(&self.ctxs).insert(id.clone(), ctx.clone());
            {
                let (ctxs, host, id2) = (self.ctxs.clone(), self.host.clone(), id.clone());
                ctx.effect(
                    || Ok(()),
                    move |()| {
                        lock(&ctxs).remove(&id2);
                        host.unload(&id2);
                    },
                )?;
            }
            self.host
                .load(spec, self.bytes.as_ref().clone())
                .await
                .map_err(|e| KernelError::Unavailable(format!("loading the component: {e}")))?;
            let g = &self.manifest.grants;
            // rpc methods first: the catch-all route below must not shadow them.
            for method in &self.manifest.client_remote {
                let (host, id, world, m) =
                    (self.host.clone(), id.clone(), self.world, method.clone());
                ctx.rpc(method, move |_, args: Value| {
                    let (host, id, m) = (host.clone(), id.clone(), m.clone());
                    async move { rpc(&host, &id, world, &m, args).await }
                })?;
            }
            if g.has(&sealpilot_kernel::Permission::Route {
                route: sealpilot_kernel::RouteKind::Api,
            }) {
                ctx.route(catch_all(self.host.clone(), id.clone(), RouteKind::Api))?;
            }
            if g.has(&sealpilot_kernel::Permission::Route {
                route: sealpilot_kernel::RouteKind::Hook,
            }) {
                ctx.hook(
                    catch_all(self.host.clone(), id.clone(), RouteKind::Hook),
                    HookLimits::default(),
                )?;
            }
            for ev in &self.manifest.events.listen {
                let (host, id) = (self.host.clone(), id.clone());
                let (name, version) = (ev.name.clone(), ev.version);
                ctx.on_json(&ev.name, ev.version, move |_, payload| {
                    let (host, id, name) = (host.clone(), id.clone(), name.clone());
                    Box::pin(async move {
                        let env = EventEnvelope {
                            name,
                            version,
                            seq: None,
                            ts_ms: crate::now_ms(),
                            payload: payload.to_string(),
                        };
                        if let Err(e) = host.run(&id, Call::Event(env)).await {
                            tracing::warn!(plugin = %id, "event: {e}");
                        }
                    })
                })?;
            }
            Ok(())
        })
    }
}

/// An rpc call: `analyze` of an analyzer is the analysis export; anything else is `POST /rpc/<method>` on the
/// plugin's API route.
async fn rpc(host: &WasmHost, id: &str, world: World, method: &str, args: Value) -> Result<Value> {
    let fail = |e: PluginError| -> anyhow::Error {
        match e {
            PluginError::Denied(m) => KernelError::PermissionDenied {
                plugin: id.to_string(),
                permission: m,
            }
            .into(),
            PluginError::Invalid(m) => KernelError::InvalidConfig(vec![m]).into(),
            PluginError::Limit(m) => KernelError::RateLimited(m).into(),
            PluginError::Unavailable(m) | PluginError::NotFound(m) => {
                KernelError::Unavailable(m).into()
            }
            PluginError::Internal(m) => anyhow::anyhow!(m),
        }
    };
    let reply = if world == World::Analyzer && method == "analyze" {
        // A JSON string is passed as the raw input; anything else as JSON text.
        let input = match args {
            Value::Null => "{}".to_string(),
            Value::String(s) => s,
            other => other.to_string(),
        };
        host.run(id, Call::Analyze(input)).await
    } else {
        host.run(
            id,
            Call::Handle {
                route: RouteKind::Api,
                request: HttpRequest {
                    method: Method::Post,
                    url: format!("/rpc/{method}"),
                    headers: vec![("content-type".into(), "application/json".into())],
                    body: args.to_string().into_bytes(),
                },
            },
        )
        .await
    };
    match reply {
        Ok(Reply::Text(t)) => Ok(serde_json::from_str(&t).unwrap_or(Value::String(t))),
        Ok(Reply::Response(r)) if (200..300).contains(&r.status) => {
            Ok(serde_json::from_slice(&r.body)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&r.body).into())))
        }
        Ok(Reply::Response(r)) => Err(fail(match r.status {
            403 => PluginError::Denied(String::from_utf8_lossy(&r.body).into()),
            400 => PluginError::Invalid(String::from_utf8_lossy(&r.body).into()),
            404 => PluginError::NotFound(format!("rpc {method}")),
            _ => PluginError::Internal(format!("status {}", r.status)),
        })),
        Ok(_) => Err(anyhow::anyhow!("unexpected reply")),
        Err(sealpilot_wasm_host::HostError::Plugin(e)) => Err(fail(e)),
        Err(sealpilot_wasm_host::HostError::PermissionDenied { needed, .. }) => {
            Err(fail(PluginError::Denied(needed)))
        }
        Err(e) => Err(KernelError::Unavailable(e.to_string()).into()),
    }
}

/// The host imports, served by each plugin's kernel `Ctx`. Process plugins use it too (`super::process`).
pub struct KernelHostApi {
    ctxs: Arc<Mutex<HashMap<String, Ctx>>>,
}

impl KernelHostApi {
    pub fn new(ctxs: Arc<Mutex<HashMap<String, Ctx>>>) -> KernelHostApi {
        KernelHostApi { ctxs }
    }
}

pub(crate) fn to_plugin_error(e: anyhow::Error) -> PluginError {
    match KernelError::of(&e) {
        Some(KernelError::PermissionDenied { permission, .. }) => {
            PluginError::Denied(permission.clone())
        }
        Some(KernelError::EgressRefused(m)) | Some(KernelError::PrivacyRefused(m)) => {
            PluginError::Denied(m.clone())
        }
        Some(KernelError::RateLimited(m)) => PluginError::Limit(m.clone()),
        Some(KernelError::Unavailable(m)) | Some(KernelError::Timeout(m)) => {
            PluginError::Unavailable(m.clone())
        }
        Some(KernelError::InvalidConfig(m)) => PluginError::Invalid(m.join("; ")),
        Some(KernelError::Conflict(m)) => PluginError::Limit(m.clone()),
        Some(other) => PluginError::Internal(other.to_string()),
        None => PluginError::Internal("host error".into()),
    }
}

impl KernelHostApi {
    fn ctx(&self, plugin: &str) -> std::result::Result<Ctx, PluginError> {
        lock(&self.ctxs)
            .get(plugin)
            .cloned()
            .ok_or_else(|| PluginError::Unavailable("the plugin is not running".into()))
    }
}

fn query_of(f: TradeFilter) -> std::result::Result<TradeQuery, PluginError> {
    let accounts = f
        .accounts
        .iter()
        .map(|a| a.parse::<i64>())
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| PluginError::Invalid("account ids are numbers".into()))?;
    Ok(TradeQuery {
        accounts,
        inst: f.inst,
        base: f.base,
        dir: f.dir.map(|d| match d {
            WDir::Long => sealpilot_kernel::events::Dir::Long,
            WDir::Short => sealpilot_kernel::events::Dir::Short,
        }),
        from_ms: f.from_ms,
        to_ms: f.to_ms,
        limit: f.limit,
    })
}

fn secret_ref(reference: &str) -> std::result::Result<SecretRef, PluginError> {
    // `<scope>:<rest>` in the WIT grammar, `<scope>/<rest>` in the kernel's.
    let (scope, rest) = reference
        .split_once(':')
        .ok_or_else(|| PluginError::Invalid("expected <scope>:<name>".into()))?;
    if rest.is_empty() || rest.contains('/') {
        return Err(PluginError::Invalid("bad secret reference".into()));
    }
    Ok(SecretRef::new(format!(
        "{scope}/{}",
        rest.replace(':', "/")
    )))
}

#[async_trait]
impl HostApi for KernelHostApi {
    async fn log(&self, plugin: &str, level: LogLevel, message: &str) {
        match level {
            LogLevel::Error => tracing::error!(plugin, "{message}"),
            LogLevel::Warn => tracing::warn!(plugin, "{message}"),
            LogLevel::Info => tracing::info!(plugin, "{message}"),
            _ => tracing::debug!(plugin, "{message}"),
        }
    }

    async fn trades_query(
        &self,
        plugin: &str,
        _scope: &TradeScope,
        filter: TradeFilter,
    ) -> std::result::Result<Vec<WTrade>, PluginError> {
        let ctx = self.ctx(plugin)?;
        let rows = ctx
            .trades()
            .trips(query_of(filter)?)
            .await
            .map_err(to_plugin_error)?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let t = r.trip;
                WTrade {
                    account: r.account.to_string(),
                    key: t.key,
                    inst: t.inst,
                    base: t.base,
                    dir: match t.dir {
                        sealpilot_kernel::events::Dir::Long => WDir::Long,
                        sealpilot_kernel::events::Dir::Short => WDir::Short,
                    },
                    opened_ms: t.opened_ms,
                    closed_ms: t.closed_ms,
                    entry_px: t.entry_px,
                    exit_px: t.exit_px,
                    max_qty: t.max_qty,
                    notional: t.notional,
                    gross: t.gross,
                    fee: t.fee,
                    funding: t.funding,
                    net: t.net,
                    liquidated: t.liquidated,
                    carried: t.carried,
                    leverage: t.leverage,
                }
            })
            .collect())
    }

    async fn fills_query(
        &self,
        plugin: &str,
        _scope: &TradeScope,
        filter: TradeFilter,
    ) -> std::result::Result<Vec<WFill>, PluginError> {
        let ctx = self.ctx(plugin)?;
        let rows = ctx
            .trades()
            .fills(query_of(filter)?)
            .await
            .map_err(to_plugin_error)?;
        Ok(rows
            .into_iter()
            .map(|f| WFill {
                account: f.account.to_string(),
                inst: f.inst,
                ts_ms: f.ts,
                side: match f.side {
                    sealpilot_kernel::events::Side::Buy => WSide::Buy,
                    sealpilot_kernel::events::Side::Sell => WSide::Sell,
                },
                pos_side: match f.pos_side.as_str() {
                    "long" => PosSide::Long,
                    "short" => PosSide::Short,
                    _ => PosSide::Both,
                },
                px: f.px,
                qty: f.qty,
                fee: f.fee,
                realized: f.realized,
                maker: f.maker,
                trade_id: f.trade_id,
                order_id: f.order_id,
            })
            .collect())
    }

    async fn kv_get(
        &self,
        plugin: &str,
        key: &str,
    ) -> std::result::Result<Option<Vec<u8>>, PluginError> {
        self.ctx(plugin)?
            .kv()
            .get::<Vec<u8>>(key)
            .await
            .map_err(to_plugin_error)
    }

    async fn kv_set(
        &self,
        plugin: &str,
        key: &str,
        value: Vec<u8>,
    ) -> std::result::Result<(), PluginError> {
        self.ctx(plugin)?
            .kv()
            .set(key, &value)
            .await
            .map_err(to_plugin_error)
    }

    async fn kv_remove(&self, plugin: &str, key: &str) -> std::result::Result<(), PluginError> {
        self.ctx(plugin)?
            .kv()
            .delete(key)
            .await
            .map(|_| ())
            .map_err(to_plugin_error)
    }

    async fn kv_list(
        &self,
        plugin: &str,
        prefix: &str,
    ) -> std::result::Result<Vec<String>, PluginError> {
        self.ctx(plugin)?
            .kv()
            .keys(prefix)
            .await
            .map_err(to_plugin_error)
    }

    async fn http_fetch(
        &self,
        plugin: &str,
        request: HttpRequest,
        max_body: usize,
    ) -> std::result::Result<HttpResponse, PluginError> {
        let ctx = self.ctx(plugin)?;
        let method = match request.method {
            Method::Get => reqwest::Method::GET,
            Method::Head => reqwest::Method::HEAD,
            Method::Post => reqwest::Method::POST,
            Method::Put => reqwest::Method::PUT,
            Method::Patch => reqwest::Method::PATCH,
            Method::Delete => reqwest::Method::DELETE,
        };
        let mut req = EgressRequest::new(method, request.url);
        req.headers = request.headers;
        if !request.body.is_empty() {
            req.body = Some(request.body);
        }
        let r = ctx.http().send(req).await.map_err(to_plugin_error)?;
        if r.body.len() > max_body {
            return Err(PluginError::Limit(format!(
                "response body over {max_body} bytes"
            )));
        }
        Ok(HttpResponse {
            status: r.status,
            headers: r.headers,
            body: r.body.to_vec(),
        })
    }

    async fn vault_open(
        &self,
        plugin: &str,
        reference: &str,
    ) -> std::result::Result<(), PluginError> {
        let ctx = self.ctx(plugin)?;
        let r = secret_ref(reference)?;
        match r.permission() {
            Some(p @ sealpilot_kernel::Permission::SignExchange) => {
                ctx.require(&p).map_err(to_plugin_error)
            }
            _ => Err(PluginError::Denied(format!("secrets:sign:{}", r.scope()))),
        }
    }

    async fn vault_sign(
        &self,
        plugin: &str,
        reference: &str,
        input: SignInput,
    ) -> std::result::Result<Vec<u8>, PluginError> {
        let ctx = self.ctx(plugin)?;
        let r = secret_ref(reference)?;
        let v = ctx.vault();
        match input {
            SignInput::HmacSha256(b) => v.sign_hmac_sha256(&r, &b).await.map(|x| x.to_vec()),
            SignInput::Ed25519(b) => v.sign_ed25519(&r, &b).await.map(|x| x.to_vec()),
            SignInput::Eip712(s) => {
                let doc: Value = serde_json::from_str(&s)
                    .map_err(|_| PluginError::Invalid("EIP-712 data must be JSON".into()))?;
                v.sign_eip712(&r, &doc).await
            }
        }
        .map_err(to_plugin_error)
    }

    async fn llm_complete(
        &self,
        plugin: &str,
        request: LlmRequest,
    ) -> std::result::Result<Completion, PluginError> {
        let ctx = self.ctx(plugin)?;
        let messages = request
            .messages
            .into_iter()
            .map(|m| match m.role {
                LlmRole::System => LlmMessage::system(m.content),
                LlmRole::Assistant => LlmMessage {
                    role: "assistant".into(),
                    content: m.content,
                },
                _ => LlmMessage {
                    role: "user".into(),
                    content: m.content,
                },
            })
            .collect();
        let r = ctx
            .llm()
            .complete(messages, Vec::new())
            .await
            .map_err(to_plugin_error)?;
        let usage = r.usage.unwrap_or_default();
        Ok(Completion {
            text: r.text,
            model: r.model.unwrap_or_default(),
            input_tokens: usage["input"].as_u64().unwrap_or(0) as u32,
            output_tokens: usage["output"].as_u64().unwrap_or(0) as u32,
        })
    }

    async fn notify_send(
        &self,
        plugin: &str,
        n: WNotification,
    ) -> std::result::Result<(), PluginError> {
        let ctx = self.ctx(plugin)?;
        ctx.notify()
            .send(Notification {
                title: n.title,
                body: n.body,
                level: match n.severity {
                    sealpilot_wasm_host::Severity::Info => NotifyLevel::Info,
                    sealpilot_wasm_host::Severity::Warn => NotifyLevel::Warn,
                    sealpilot_wasm_host::Severity::Critical => NotifyLevel::Alert,
                },
                url: n.link,
                plugin: String::new(),
            })
            .await
            .map(|_| ())
            .map_err(to_plugin_error)
    }

    async fn events_emit(
        &self,
        plugin: &str,
        event: EventEnvelope,
    ) -> std::result::Result<(), PluginError> {
        let ctx = self.ctx(plugin)?;
        let payload: Value = serde_json::from_str(&event.payload)
            .map_err(|_| PluginError::Invalid("the payload must be JSON".into()))?;
        ctx.emit_json(&event.name, event.version, false, payload)
            .await
            .map_err(to_plugin_error)
    }
}
