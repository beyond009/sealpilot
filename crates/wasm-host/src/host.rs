//! The engine, loaded plugins and the call path.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::Semaphore;
use wasmtime::component::{Component, HasSelf, InstancePre, Linker};
use wasmtime::{Engine, OptLevel, Store, Strategy, UpdateDeadline, WasmFeatures};

use crate::api::HostApi;
use crate::bindings::exports::sealpilot::plugin::{
    analysis, delivery, exchange, lifecycle, routes, rules, tool,
};
use crate::bindings::Host_;
use crate::error::HostError;
use crate::grants::{Grants, RouteKind};
use crate::inspect::{allowed_features, inspect_with_limit, ComponentReport, World};
use crate::limits::{CompileCache, HostConfig, Limits};
use crate::state::CallState;
use crate::{
    Balance, Evaluation, EventEnvelope, Fill, HttpRequest, HttpResponse, Notification, PluginError,
    Position, ToolSpec, Violation,
};

/// Extra time past the deadline before the call future is dropped. The
/// epoch check normally stops guest code first; this catches a host import
/// that hangs.
const DEADLINE_GRACE: Duration = Duration::from_millis(250);

/// What to load.
#[derive(Debug, Clone)]
pub struct PluginSpec {
    /// Plugin id from the manifest.
    pub id: String,
    /// The permissions the owner granted.
    pub grants: Grants,
    /// Limits; `None` uses the host's defaults.
    pub limits: Option<Limits>,
    /// Configuration passed to `lifecycle.init` on every call (JSON).
    pub config: String,
    /// The world the manifest declares; loading fails if the component
    /// targets another one.
    pub world: Option<World>,
}

impl PluginSpec {
    /// A spec with no grants, default limits and an empty config.
    pub fn new(id: impl Into<String>) -> PluginSpec {
        PluginSpec {
            id: id.into(),
            grants: Grants::none(),
            limits: None,
            config: "{}".into(),
            world: None,
        }
    }

    pub fn grants(mut self, grants: Grants) -> Self {
        self.grants = grants;
        self
    }

    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = Some(limits);
        self
    }

    pub fn config(mut self, config: impl Into<String>) -> Self {
        self.config = config.into();
        self
    }

    pub fn world(mut self, world: World) -> Self {
        self.world = Some(world);
        self
    }
}

/// One export call.
#[derive(Debug, Clone)]
pub enum Call {
    /// Only `lifecycle.init`, to check a configuration.
    Init,
    /// `lifecycle.on-event`.
    Event(EventEnvelope),
    /// `routes.handle`; needs `route:<kind>`.
    Handle {
        route: RouteKind,
        request: HttpRequest,
    },
    /// `analysis.analyze`.
    Analyze(String),
    /// `delivery.deliver`.
    Deliver(Notification),
    /// `exchange.fetch-fills`.
    FetchFills {
        account: String,
        since_ms: i64,
        limit: u32,
    },
    /// `exchange.fetch-positions`.
    FetchPositions(String),
    /// `exchange.fetch-balances`.
    FetchBalances(String),
    /// `rules.schema`.
    RulesSchema,
    /// `rules.evaluate`.
    Evaluate(Evaluation),
    /// `tool.describe`.
    DescribeTools,
    /// `tool.invoke`.
    InvokeTool { name: String, arguments: String },
}

impl Call {
    /// The exported interface the call needs.
    pub fn export(&self) -> &'static str {
        match self {
            Call::Init | Call::Event(_) => "lifecycle",
            Call::Handle { .. } => "routes",
            Call::Analyze(_) => "analysis",
            Call::Deliver(_) => "delivery",
            Call::FetchFills { .. } | Call::FetchPositions(_) | Call::FetchBalances(_) => {
                "exchange"
            }
            Call::RulesSchema | Call::Evaluate(_) => "rules",
            Call::DescribeTools | Call::InvokeTool { .. } => "tool",
        }
    }
}

/// What a call returned.
#[derive(Debug, Clone)]
pub enum Reply {
    Unit,
    Response(HttpResponse),
    Text(String),
    Fills(Vec<Fill>),
    Positions(Vec<Position>),
    Balances(Vec<Balance>),
    Violations(Vec<Violation>),
    Tools(Vec<ToolSpec>),
}

impl Reply {
    /// Approximate size of the value in host memory, for the output cap.
    fn size(&self) -> usize {
        const ROW: usize = 96;
        match self {
            Reply::Unit => 0,
            Reply::Response(r) => {
                r.body.len()
                    + r.headers
                        .iter()
                        .map(|(k, v)| k.len() + v.len())
                        .sum::<usize>()
            }
            Reply::Text(s) => s.len(),
            Reply::Fills(v) => v
                .iter()
                .map(|f| ROW + f.account.len() + f.inst.len() + f.trade_id.len() + f.order_id.len())
                .sum(),
            Reply::Positions(v) => v
                .iter()
                .map(|p| ROW + p.account.len() + p.inst.len() + p.base.len())
                .sum(),
            Reply::Balances(v) => v.iter().map(|b| ROW + b.asset.len()).sum(),
            Reply::Violations(v) => v
                .iter()
                .map(|x| {
                    ROW + x.rule_id.len() + x.message.len() + x.key.as_ref().map_or(0, String::len)
                })
                .sum(),
            Reply::Tools(v) => v
                .iter()
                .map(|t| ROW + t.name.len() + t.description.len() + t.input_schema.len())
                .sum(),
        }
    }
}

/// A plugin's health as the host sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginStatus {
    pub id: String,
    pub world: World,
    /// Calls started.
    pub calls: u64,
    /// Calls that failed with a counted error (see [`HostError::is_failure`]).
    pub failures: u64,
    /// Counted failures inside the policy window.
    pub recent_failures: u32,
    /// Disabled by the failure policy.
    pub disabled: bool,
    /// The last counted failure.
    pub last_error: Option<String>,
}

#[derive(Debug, Default)]
struct Health {
    calls: u64,
    failures: u64,
    recent: VecDeque<Instant>,
    disabled: bool,
    last_error: Option<String>,
}

struct Indices {
    lifecycle: lifecycle::GuestIndices,
    routes: Option<routes::GuestIndices>,
    analysis: Option<analysis::GuestIndices>,
    delivery: Option<delivery::GuestIndices>,
    exchange: Option<exchange::GuestIndices>,
    rules: Option<rules::GuestIndices>,
    tool: Option<tool::GuestIndices>,
}

struct Loaded {
    id: Arc<str>,
    report: ComponentReport,
    grants: Arc<Grants>,
    limits: Arc<Limits>,
    config: RwLock<String>,
    pre: InstancePre<CallState>,
    idx: Indices,
    health: Mutex<Health>,
}

struct Inner {
    engine: Engine,
    linker: Linker<CallState>,
    api: Arc<dyn HostApi>,
    config: HostConfig,
    plugins: RwLock<HashMap<String, Arc<Loaded>>>,
    permits: Semaphore,
    stop: Arc<AtomicBool>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The WASM plugin host. Cheap to clone; clones share plugins and engine.
#[derive(Clone)]
pub struct WasmHost {
    inner: Arc<Inner>,
}

/// Same feature set as [`crate::inspect::ALLOWED_FEATURES`], expressed in `wasmtime`'s `WasmFeatures`.
const ENGINE_ALLOWED_FEATURES: WasmFeatures = allowed_features!(WasmFeatures);

/// Builds the engine configuration: component model, Cranelift, epoch
/// interruption, no fuel, and exactly [`crate::inspect::ALLOWED_FEATURES`].
fn engine_config(cfg: &HostConfig) -> Result<wasmtime::Config, HostError> {
    let mut c = wasmtime::Config::new();
    c.strategy(Strategy::Cranelift)
        .cranelift_opt_level(OptLevel::Speed)
        .epoch_interruption(true)
        .consume_fuel(false)
        .wasm_features(
            WasmFeatures::all().difference(ENGINE_ALLOWED_FEATURES),
            false,
        )
        .wasm_features(ENGINE_ALLOWED_FEATURES, true)
        .wasm_component_model(true)
        .wasm_multi_memory(false)
        .wasm_memory64(false)
        .max_wasm_stack(cfg.max_wasm_stack)
        .async_stack_size((cfg.max_wasm_stack * 4).max(2 << 20));
    #[cfg(feature = "cache")]
    {
        let cache = match &cfg.cache {
            CompileCache::Disabled => None,
            CompileCache::System => Some(wasmtime::CacheConfig::new()),
            CompileCache::Dir(dir) => {
                let mut c = wasmtime::CacheConfig::new();
                c.with_directory(dir);
                Some(c)
            }
        };
        if let Some(cache) = cache {
            let cache = wasmtime::Cache::new(cache)
                .map_err(|e| HostError::Internal(format!("compile cache: {e}")))?;
            c.cache(Some(cache));
        }
    }
    #[cfg(not(feature = "cache"))]
    if cfg.cache != CompileCache::Disabled {
        return Err(HostError::Internal(
            "compile cache: built without the `cache` feature".into(),
        ));
    }
    Ok(c)
}

impl WasmHost {
    /// Builds the engine and the linker, and starts the epoch ticker.
    ///
    /// The linker holds only `sealpilot:plugin` imports. No WASI is linked.
    pub fn new(config: HostConfig, api: Arc<dyn HostApi>) -> Result<WasmHost, HostError> {
        let engine = Engine::new(&engine_config(&config)?)
            .map_err(|e| HostError::Internal(format!("engine: {e}")))?;
        let mut linker = Linker::<CallState>::new(&engine);
        Host_::add_to_linker::<CallState, HasSelf<CallState>>(&mut linker, |s| s)
            .map_err(|e| HostError::Internal(format!("linker: {e}")))?;

        let stop = Arc::new(AtomicBool::new(false));
        let tick = config.epoch_tick.max(Duration::from_millis(1));
        {
            let engine = engine.clone();
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("sp-wasm-epoch".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(tick);
                        engine.increment_epoch();
                    }
                })
                .map_err(|e| HostError::Internal(format!("epoch thread: {e}")))?;
        }

        Ok(WasmHost {
            inner: Arc::new(Inner {
                permits: Semaphore::new(config.max_concurrent_calls.max(1)),
                engine,
                linker,
                api,
                config,
                plugins: RwLock::new(HashMap::new()),
                stop,
            }),
        })
    }

    /// The host configuration.
    pub fn config(&self) -> &HostConfig {
        &self.inner.config
    }

    /// Inspects, compiles and pre-links a plugin. Compilation runs on a
    /// blocking thread so the async executor is never held up.
    pub async fn load(
        &self,
        spec: PluginSpec,
        bytes: Vec<u8>,
    ) -> Result<ComponentReport, HostError> {
        if self
            .inner
            .plugins
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&spec.id)
        {
            return Err(HostError::AlreadyLoaded(spec.id));
        }
        let report = inspect_with_limit(&bytes, self.inner.config.max_component_bytes)?;
        if let Some(expected) = spec.world {
            if expected != report.world {
                return Err(HostError::WrongWorld {
                    expected,
                    actual: report.world,
                });
            }
        }
        check_config(&spec.config)?;

        let inner = self.inner.clone();
        let loaded = tokio::task::spawn_blocking(move || -> Result<Loaded, HostError> {
            let component = Component::from_binary(&inner.engine, &bytes)
                .map_err(|e| HostError::Compile(format!("{e:#}")))?;
            let pre = inner
                .linker
                .instantiate_pre(&component)
                .map_err(|e| HostError::Instantiate(format!("{e:#}")))?;
            let idx = indices(&pre, report.world)?;
            Ok(Loaded {
                id: spec.id.as_str().into(),
                limits: Arc::new(spec.limits.unwrap_or_else(|| inner.config.limits.clone())),
                grants: Arc::new(spec.grants),
                config: RwLock::new(spec.config),
                report,
                pre,
                idx,
                health: Mutex::new(Health::default()),
            })
        })
        .await
        .map_err(|e| HostError::Internal(format!("compile task: {e}")))??;

        let report = loaded.report.clone();
        let mut plugins = self
            .inner
            .plugins
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if plugins.contains_key(&*loaded.id) {
            return Err(HostError::AlreadyLoaded(loaded.id.to_string()));
        }
        plugins.insert(loaded.id.to_string(), Arc::new(loaded));
        Ok(report)
    }

    /// Unloads a plugin. Calls already running finish on their own instance.
    pub fn unload(&self, id: &str) -> bool {
        self.inner
            .plugins
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)
            .is_some()
    }

    /// Replaces a plugin's configuration. Takes effect on the next call.
    pub fn configure(&self, id: &str, config: impl Into<String>) -> Result<(), HostError> {
        let config = config.into();
        check_config(&config)?;
        let plugin = self.plugin(id)?;
        *plugin.config.write().unwrap_or_else(|e| e.into_inner()) = config;
        Ok(())
    }

    /// Ids of loaded plugins, sorted.
    pub fn plugins(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .inner
            .plugins
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        ids.sort();
        ids
    }

    /// The plugin's health, if loaded.
    pub fn status(&self, id: &str) -> Option<PluginStatus> {
        let plugin = self.plugin(id).ok()?;
        let window = self.inner.config.failure_policy.map(|p| p.window);
        let mut h = plugin.health.lock().unwrap_or_else(|e| e.into_inner());
        prune(&mut h.recent, window);
        Some(PluginStatus {
            id: id.to_string(),
            world: plugin.report.world,
            calls: h.calls,
            failures: h.failures,
            recent_failures: h.recent.len() as u32,
            disabled: h.disabled,
            last_error: h.last_error.clone(),
        })
    }

    /// Re-enables a plugin the failure policy disabled and clears its recent
    /// failures.
    pub fn reset(&self, id: &str) -> Result<(), HostError> {
        let plugin = self.plugin(id)?;
        let mut h = plugin.health.lock().unwrap_or_else(|e| e.into_inner());
        h.disabled = false;
        h.recent.clear();
        Ok(())
    }

    fn plugin(&self, id: &str) -> Result<Arc<Loaded>, HostError> {
        self.inner
            .plugins
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .ok_or_else(|| HostError::NotLoaded(id.to_string()))
    }

    /// Runs one call in a fresh instance: `lifecycle.init` with the plugin's
    /// configuration, then the export. See the crate docs for the limits.
    pub async fn run(&self, id: &str, call: Call) -> Result<Reply, HostError> {
        let plugin = self.plugin(id)?;
        let world = plugin.report.world;
        let export = call.export();
        if !world.exports().contains(&export) {
            return Err(HostError::Unsupported { world, export });
        }
        if let Call::Handle { route, .. } = &call {
            if !plugin.grants.allows_route(*route) {
                return Err(HostError::RouteNotGranted(route.name()));
            }
        }
        {
            let mut h = plugin.health.lock().unwrap_or_else(|e| e.into_inner());
            if h.disabled {
                return Err(HostError::Disabled {
                    id: id.to_string(),
                    failures: h.recent.len() as u32,
                });
            }
            h.calls += 1;
        }

        let _permit = self
            .inner
            .permits
            .acquire()
            .await
            .map_err(|e| HostError::Internal(e.to_string()))?;
        let result = self.invoke(&plugin, call).await;
        if let Err(e) = &result {
            if e.is_failure() {
                self.record_failure(&plugin, e);
            }
        }
        result
    }

    fn record_failure(&self, plugin: &Loaded, err: &HostError) {
        let policy = self.inner.config.failure_policy;
        let mut h = plugin.health.lock().unwrap_or_else(|e| e.into_inner());
        h.failures += 1;
        h.last_error = Some(err.to_string());
        h.recent.push_back(Instant::now());
        prune(&mut h.recent, policy.map(|p| p.window));
        if let Some(p) = policy {
            if h.recent.len() as u32 >= p.max_failures {
                h.disabled = true;
            }
        }
        tracing::warn!(plugin = %plugin.id, error = %err, "wasm plugin call failed");
    }

    async fn invoke(&self, plugin: &Loaded, call: Call) -> Result<Reply, HostError> {
        let limits = plugin.limits.clone();
        let state = CallState::new(
            plugin.id.clone(),
            plugin.grants.clone(),
            limits.clone(),
            self.inner.api.clone(),
        );
        let mut store = Store::new(&self.inner.engine, state);
        store.limiter(|s| &mut s.limiter);
        // Check the deadline once per epoch tick; until then, yield to the
        // executor so a busy guest never holds a worker thread for long.
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(|mut st| {
            if Instant::now() >= st.data().deadline_at {
                st.data_mut().deadline_hit = true;
                return Err(wasmtime::Error::msg("deadline exceeded"));
            }
            Ok(UpdateDeadline::Yield(1))
        });

        let config = plugin
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let outcome = tokio::time::timeout(
            limits.deadline + DEADLINE_GRACE,
            exec(plugin, &mut store, &config, call),
        )
        .await;
        let state = store.data();
        match outcome {
            Err(_) => Err(HostError::DeadlineExceeded(limits.deadline)),
            Ok(Err(err)) => Err(classify(&err, state)),
            Ok(Ok(Err(e))) => Err(HostError::Plugin(e)),
            Ok(Ok(Ok(reply))) => check_output(reply, &limits),
        }
    }
}

fn check_config(config: &str) -> Result<(), HostError> {
    serde_json::from_str::<serde_json::Value>(config)
        .map(|_| ())
        .map_err(|e| HostError::Config(e.to_string()))
}

fn prune(recent: &mut VecDeque<Instant>, window: Option<Duration>) {
    let Some(window) = window else { return };
    let now = Instant::now();
    while recent
        .front()
        .is_some_and(|t| now.duration_since(*t) > window)
    {
        recent.pop_front();
    }
}

fn indices(pre: &InstancePre<CallState>, world: World) -> Result<Indices, HostError> {
    fn opt<T>(
        world: World,
        name: &str,
        f: impl FnOnce() -> wasmtime::Result<T>,
    ) -> Result<Option<T>, HostError> {
        if world.exports().contains(&name) {
            f().map(Some)
                .map_err(|e| HostError::Instantiate(format!("{e:#}")))
        } else {
            Ok(None)
        }
    }
    Ok(Indices {
        lifecycle: lifecycle::GuestIndices::new(pre)
            .map_err(|e| HostError::Instantiate(format!("{e:#}")))?,
        routes: opt(world, "routes", || routes::GuestIndices::new(pre))?,
        analysis: opt(world, "analysis", || analysis::GuestIndices::new(pre))?,
        delivery: opt(world, "delivery", || delivery::GuestIndices::new(pre))?,
        exchange: opt(world, "exchange", || exchange::GuestIndices::new(pre))?,
        rules: opt(world, "rules", || rules::GuestIndices::new(pre))?,
        tool: opt(world, "tool", || tool::GuestIndices::new(pre))?,
    })
}

fn missing(export: &str) -> wasmtime::Error {
    wasmtime::Error::msg(format!("export `{export}` not loaded"))
}

/// Instantiates, runs `init`, then the export.
async fn exec(
    plugin: &Loaded,
    store: &mut Store<CallState>,
    config: &str,
    call: Call,
) -> wasmtime::Result<Result<Reply, PluginError>> {
    let instance = plugin.pre.instantiate_async(&mut *store).await?;
    let lifecycle = plugin.idx.lifecycle.load(&mut *store, &instance)?;
    if let Err(e) = lifecycle.call_init(&mut *store, config).await? {
        return Ok(Err(e));
    }
    let idx = &plugin.idx;
    Ok(match call {
        Call::Init => Ok(Reply::Unit),
        Call::Event(ev) => lifecycle
            .call_on_event(&mut *store, &ev)
            .await?
            .map(|()| Reply::Unit),
        Call::Handle { route, request } => {
            let routes = idx.routes.as_ref().ok_or_else(|| missing("routes"))?;
            let kind = match route {
                RouteKind::Api => routes::RouteKind::Api,
                RouteKind::Hook => routes::RouteKind::Hook,
            };
            routes
                .load(&mut *store, &instance)?
                .call_handle(&mut *store, kind, &request)
                .await?
                .map(Reply::Response)
        }
        Call::Analyze(input) => idx
            .analysis
            .as_ref()
            .ok_or_else(|| missing("analysis"))?
            .load(&mut *store, &instance)?
            .call_analyze(&mut *store, &input)
            .await?
            .map(Reply::Text),
        Call::Deliver(n) => idx
            .delivery
            .as_ref()
            .ok_or_else(|| missing("delivery"))?
            .load(&mut *store, &instance)?
            .call_deliver(&mut *store, &n)
            .await?
            .map(|()| Reply::Unit),
        Call::FetchFills {
            account,
            since_ms,
            limit,
        } => idx
            .exchange
            .as_ref()
            .ok_or_else(|| missing("exchange"))?
            .load(&mut *store, &instance)?
            .call_fetch_fills(&mut *store, &account, since_ms, limit)
            .await?
            .map(Reply::Fills),
        Call::FetchPositions(account) => idx
            .exchange
            .as_ref()
            .ok_or_else(|| missing("exchange"))?
            .load(&mut *store, &instance)?
            .call_fetch_positions(&mut *store, &account)
            .await?
            .map(Reply::Positions),
        Call::FetchBalances(account) => idx
            .exchange
            .as_ref()
            .ok_or_else(|| missing("exchange"))?
            .load(&mut *store, &instance)?
            .call_fetch_balances(&mut *store, &account)
            .await?
            .map(Reply::Balances),
        Call::RulesSchema => Ok(Reply::Text(
            idx.rules
                .as_ref()
                .ok_or_else(|| missing("rules"))?
                .load(&mut *store, &instance)?
                .call_schema(&mut *store)
                .await?,
        )),
        Call::Evaluate(input) => idx
            .rules
            .as_ref()
            .ok_or_else(|| missing("rules"))?
            .load(&mut *store, &instance)?
            .call_evaluate(&mut *store, &input)
            .await?
            .map(Reply::Violations),
        Call::DescribeTools => Ok(Reply::Tools(
            idx.tool
                .as_ref()
                .ok_or_else(|| missing("tool"))?
                .load(&mut *store, &instance)?
                .call_describe(&mut *store)
                .await?,
        )),
        Call::InvokeTool { name, arguments } => idx
            .tool
            .as_ref()
            .ok_or_else(|| missing("tool"))?
            .load(&mut *store, &instance)?
            .call_invoke(&mut *store, &name, &arguments)
            .await?
            .map(Reply::Text),
    })
}

/// Maps a trap to a typed error, using what the store saw on the way.
fn classify(err: &wasmtime::Error, state: &CallState) -> HostError {
    if let Some(v) = &state.violation {
        return v.clone();
    }
    if state.deadline_hit {
        return HostError::DeadlineExceeded(state.limits.deadline);
    }
    if state.limiter.memory_hit {
        return HostError::MemoryLimit {
            limit: state.limits.memory_bytes,
        };
    }
    if let Some(trap) = err.downcast_ref::<wasmtime::Trap>() {
        if *trap == wasmtime::Trap::Interrupt {
            return HostError::DeadlineExceeded(state.limits.deadline);
        }
        return HostError::Trap(trap.to_string());
    }
    if state.limiter.table_hit {
        return HostError::Trap("table limit exceeded".into());
    }
    let msg = format!("{err:#}");
    let first = msg.lines().next().unwrap_or_default();
    HostError::Trap(first.to_string())
}

fn check_output(reply: Reply, limits: &Limits) -> Result<Reply, HostError> {
    /// Room for response headers on top of the body cap.
    const HEADER_ROOM: usize = 64 << 10;
    let (what, size, limit) = match &reply {
        Reply::Response(r) if r.body.len() > limits.max_http_body_bytes => {
            ("response body", r.body.len(), limits.max_http_body_bytes)
        }
        Reply::Response(_) => (
            "response headers",
            reply.size(),
            limits.max_http_body_bytes + HEADER_ROOM,
        ),
        _ => ("return value", reply.size(), limits.max_output_bytes),
    };
    if size > limit {
        return Err(HostError::OutputTooLarge { what, size, limit });
    }
    Ok(reply)
}
