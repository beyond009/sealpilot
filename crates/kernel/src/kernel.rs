//! The kernel: registry, lifecycle, services, bus, mounts, storage and audit.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures_util::FutureExt;
use serde::Serialize;
use serde_json::Value;
use sqlx::SqlitePool;
use tokio::sync::Notify;
use tokio::task::AbortHandle;
use tokio::time::Instant;

use crate::audit::{AuditEntry, AuditSink};
use crate::bus::{Bus, Event, Next, Payload, Query, Step, Waterfall};
use crate::ctx::{lock, panic_message, Ctx, PluginShared};
use crate::effects::Scope;
use crate::egress::{Resolver, SystemResolver};
use crate::error::{KernelError, Result};
use crate::events::SettingsChanged;
use crate::http::{AuthCheck, DenyAll, Mounts};
use crate::llm::{LabelSource, LlmBackend, StaticLabels};
use crate::manifest::Manifest;
use crate::manifest::{Localized, PluginKind, Trust};
use crate::services::{Service, ServiceInfo, Services};
use crate::storage;
use crate::stores::{AccountStore, AccountsAvailable, TradeStore, TradesAvailable};
use crate::transport::{EgressTransport, LettreSmtp, ReqwestTransport, SmtpTransport};
use crate::vault::{NoSecrets, SecretBackend};
use crate::{Plugin, BUILTIN};

/// Timeouts and limits. The defaults suit production; tests shorten them.
#[derive(Debug, Clone)]
pub struct Limits {
    /// How long `apply` may take.
    pub apply_timeout: Duration,
    /// How long one listener delivery may take.
    pub listener_timeout: Duration,
    /// How long one waterfall step or answerer may take.
    pub step_timeout: Duration,
    /// Failures within `failure_window` that auto-disable a plugin.
    pub failure_threshold: usize,
    pub failure_window: Duration,
    /// After a failed `apply`, the kernel retries after `retry_delay × failures in the window`, until the
    /// threshold auto-disables the plugin.
    pub retry_delay: Duration,
    /// Notifications per plugin per hour.
    pub notify_per_hour: u32,
    /// Model requests per plugin per hour.
    pub llm_per_hour: u32,
    pub llm_timeout: Duration,
    pub egress_timeout: Duration,
    /// Largest egress response body, bytes.
    pub egress_max_response: usize,
    /// Largest KV value, bytes of JSON.
    pub kv_max_value: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            apply_timeout: Duration::from_secs(30),
            listener_timeout: Duration::from_secs(10),
            step_timeout: Duration::from_secs(5),
            failure_threshold: 3,
            failure_window: Duration::from_secs(600),
            retry_delay: Duration::from_secs(10),
            notify_per_hour: 30,
            llm_per_hour: 120,
            llm_timeout: Duration::from_secs(120),
            egress_timeout: Duration::from_secs(20),
            egress_max_response: 8 << 20,
            kv_max_value: 1 << 20,
        }
    }
}

/// Validates `config` against a plugin's JSON Schema. The error lists each problem with its JSON pointer.
pub fn validate_config(schema: &Value, config: &Value) -> std::result::Result<(), KernelError> {
    let validator = jsonschema::validator_for(schema).map_err(|e| {
        KernelError::InvalidConfig(vec![format!("the plugin's schema is invalid: {e}")])
    })?;
    let problems: Vec<String> = validator
        .iter_errors(config)
        .map(|e| {
            let at = e.instance_path().to_string();
            if at.is_empty() {
                e.to_string()
            } else {
                format!("{at}: {e}")
            }
        })
        .take(20)
        .collect();
    if problems.is_empty() {
        Ok(())
    } else {
        Err(KernelError::InvalidConfig(problems))
    }
}

/// What the app hands the kernel.
pub struct KernelConfig {
    /// The app database. The kernel adds its own `kernel_*` tables, tracked in `kernel_schema_migrations`.
    pub pool: SqlitePool,
    /// Register the plugins in [`BUILTIN`].
    pub include_builtin: bool,
    /// More compiled-in plugins (official trust).
    pub plugins: Vec<Box<dyn Plugin>>,
    /// Session check for `/api/p/*`. Defaults to denying everything.
    pub auth: Arc<dyn AuthCheck>,
    pub secrets: Arc<dyn SecretBackend>,
    pub llm: Option<Arc<dyn LlmBackend>>,
    /// Account labels the privacy filter strips.
    pub labels: Arc<dyn LabelSource>,
    pub resolver: Arc<dyn Resolver>,
    /// The last hop of HTTPS egress, after every check. Tests use a fake.
    pub transport: Arc<dyn EgressTransport>,
    /// The last hop of SMTP submission, after every check. Tests use a fake.
    pub smtp: Arc<dyn SmtpTransport>,
    pub limits: Limits,
    /// Default provider name per service kind.
    pub default_providers: HashMap<String, String>,
    /// Enable plugins at start: those enabled before, or `default = "on"` ones never configured.
    pub autostart: bool,
    /// The app's trips, fills and live positions; plugins read them through `Ctx::trades`.
    pub trades: Option<Arc<dyn TradeStore>>,
    /// The app's accounts; plugins read them through `Ctx::accounts`.
    pub accounts: Option<Arc<dyn AccountStore>>,
    /// The owner's AI settings: which `llm` provider and connection serve each plugin. With it,
    /// `Ctx::llm` goes to the `llm.*` provider plugins instead of `llm`.
    pub llm_policy: Option<Arc<dyn crate::llm_route::LlmPolicy>>,
    /// Notes, plans, rules, alerts and the live view; plugins read them through `Ctx::journal`.
    pub journal: Option<Arc<dyn crate::journal::JournalStore>>,
    /// The last hop of WebSocket egress (`Ctx::ws`), after every check. Tests use a fake.
    pub ws: Arc<dyn crate::ws::WsTransport>,
    /// The app's trade storage, write side; `sync.history` writes through `Ctx::trade_writer`
    /// (`write:trades`).
    pub trade_writer: Option<Arc<dyn crate::trade_write::TradeWriter>>,
    /// The time plugins read through `Ctx::now_ms`, ms since the epoch. The app's clock (a test may fix it).
    pub clock: fn() -> i64,
}

/// The system clock, ms since the epoch.
pub fn system_clock() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl KernelConfig {
    pub fn new(pool: SqlitePool) -> KernelConfig {
        KernelConfig {
            pool,
            include_builtin: true,
            plugins: Vec::new(),
            auth: Arc::new(DenyAll),
            secrets: Arc::new(NoSecrets),
            llm: None,
            labels: Arc::new(StaticLabels::default()),
            resolver: Arc::new(SystemResolver),
            transport: Arc::new(ReqwestTransport),
            smtp: Arc::new(LettreSmtp),
            limits: Limits::default(),
            default_providers: HashMap::new(),
            autostart: true,
            trades: None,
            accounts: None,
            llm_policy: None,
            journal: None,
            ws: Arc::new(crate::ws::TungsteniteWs),
            trade_writer: None,
            clock: system_clock,
        }
    }
}

/// Lifecycle: `Discovered → Resolved → Waiting(services) → Active ⇄ Reconfiguring → Stopped | Failed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PluginState {
    /// Registered; the manifest is being checked.
    Discovered,
    /// Manifest valid; not running.
    Resolved,
    /// Enabled, waiting for providers of these required services.
    Waiting {
        missing: Vec<String>,
    },
    Active,
    /// Configuration changed; the scope is being rebuilt.
    Reconfiguring,
    /// Disabled after running.
    Stopped,
    Failed {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct PluginStatus {
    pub id: String,
    pub name: Localized,
    pub version: String,
    pub kind: PluginKind,
    pub trust: Trust,
    pub state: PluginState,
    pub enabled: bool,
    pub auto_disabled: bool,
    pub live_effects: usize,
    pub live_tasks: usize,
    pub recent_failures: usize,
    pub last_error: Option<String>,
}

/// An event as seen by [`Kernel::subscribe`]: for the app's SSE stream (`GET /api/kernel/events`) and for
/// hosts that forward events as JSON.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TappedEvent {
    pub event: String,
    pub version: u32,
    pub payload: Value,
    /// Log sequence for durable events.
    pub seq: Option<i64>,
    /// A self-test event ([`crate::Event::is_test`]): the app's sinks and the browser stream skip it; only the
    /// self-test that sent it reads it.
    #[serde(skip)]
    pub test: bool,
}

/// Plugins that hear self-test events (id prefixes): the official rules engines, which judge the synthetic trade
/// without remembering it. `rules.` is a reserved prefix, so no third-party plugin matches. Nothing else (trial,
/// benchmark, AI features, third-party listeners) ever receives a test event, and test events are never logged.
pub const TEST_HEARS: &[&str] = &["rules."];

/// May the listener of plugin `id` receive a self-test event?
pub fn hears_tests(id: &str) -> bool {
    TEST_HEARS.iter().any(|p| id.starts_with(p))
}

struct Slot {
    plugin: Arc<dyn Plugin>,
    shared: Arc<PluginShared>,
    trust: Trust,
    state: PluginState,
    enabled: bool,
    config: Value,
    scope: Option<Scope>,
    failures: VecDeque<Instant>,
    auto_disabled: bool,
    last_error: Option<String>,
}

/// The kernel.
pub struct Kernel {
    me: Weak<Kernel>,
    pub(crate) pool: SqlitePool,
    pub(crate) plugin_pool: SqlitePool,
    pub(crate) limits: Limits,
    slots: Mutex<BTreeMap<String, Slot>>,
    rejected: Mutex<Vec<(String, String)>>,
    ops: tokio::sync::Mutex<()>,
    pub(crate) services: Services,
    pub(crate) bus: Bus,
    pub(crate) mounts: Mounts,
    pub(crate) audit: AuditSink,
    pub(crate) secrets: Arc<dyn SecretBackend>,
    pub(crate) llm: Option<Arc<dyn LlmBackend>>,
    pub(crate) labels: Arc<dyn LabelSource>,
    pub(crate) resolver: Arc<dyn Resolver>,
    pub(crate) transport: Arc<dyn EgressTransport>,
    pub(crate) smtp: Arc<dyn SmtpTransport>,
    pub(crate) auth: Arc<dyn AuthCheck>,
    pub(crate) trades: Option<Arc<dyn TradeStore>>,
    pub(crate) accounts: Option<Arc<dyn AccountStore>>,
    pub(crate) llm_policy: Option<Arc<dyn crate::llm_route::LlmPolicy>>,
    pub(crate) journal: Option<Arc<dyn crate::journal::JournalStore>>,
    pub(crate) ws: Arc<dyn crate::ws::WsTransport>,
    pub(crate) trade_writer: Option<Arc<dyn crate::trade_write::TradeWriter>>,
    pub(crate) clock: fn() -> i64,
    /// OAuth access tokens the kernel minted for plugins (never handed out).
    pub(crate) oauth: crate::oauth::TokenCache,
    reconcile: Arc<Notify>,
    /// Set by [`Kernel::shutdown`]: nothing starts again once the kernel is stopping.
    stopping: std::sync::atomic::AtomicBool,
    tap: tokio::sync::broadcast::Sender<TappedEvent>,
    background: Mutex<Vec<AbortHandle>>,
}

impl Drop for Kernel {
    fn drop(&mut self) {
        for h in lock(&self.background).drain(..) {
            h.abort();
        }
    }
}

impl Kernel {
    /// Runs the kernel migrations, registers plugins and, with `autostart`, enables them.
    pub async fn start(cfg: KernelConfig) -> Result<Arc<Kernel>> {
        storage::migrate_kernel(&cfg.pool).await?;
        let plugin_pool = storage::plugin_pool(&cfg.pool).await?;
        let (audit, audit_task) = AuditSink::start(cfg.pool.clone());
        let mounts = Mounts::default();
        mounts.load_tokens(&cfg.pool).await?;
        let kernel = Arc::new_cyclic(|me| Kernel {
            me: me.clone(),
            pool: cfg.pool.clone(),
            plugin_pool,
            limits: cfg.limits,
            slots: Mutex::new(BTreeMap::new()),
            rejected: Mutex::new(Vec::new()),
            ops: tokio::sync::Mutex::new(()),
            services: Services::default(),
            bus: Bus::default(),
            mounts,
            audit,
            secrets: cfg.secrets,
            llm: cfg.llm,
            labels: cfg.labels,
            resolver: cfg.resolver,
            transport: cfg.transport,
            smtp: cfg.smtp,
            auth: cfg.auth,
            trades: cfg.trades,
            accounts: cfg.accounts,
            llm_policy: cfg.llm_policy,
            journal: cfg.journal,
            ws: cfg.ws,
            trade_writer: cfg.trade_writer,
            clock: cfg.clock,
            oauth: Default::default(),
            reconcile: Arc::new(Notify::new()),
            stopping: std::sync::atomic::AtomicBool::new(false),
            tap: tokio::sync::broadcast::channel(1024).0,
            background: Mutex::new(vec![audit_task]),
        });
        kernel.services.set_defaults(cfg.default_providers);
        if kernel.trades.is_some() {
            kernel
                .services
                .insert(None, crate::DEFAULT_NAME, Arc::new(TradesAvailable))?;
        }
        if kernel.accounts.is_some() {
            kernel
                .services
                .insert(None, crate::DEFAULT_NAME, Arc::new(AccountsAvailable))?;
        }

        let mut plugins: Vec<Box<dyn Plugin>> = Vec::new();
        if cfg.include_builtin {
            for ctor in BUILTIN {
                match catch_unwind(ctor) {
                    Ok(p) => plugins.push(p),
                    Err(p) => {
                        let msg = format!("constructor panicked: {}", panic_message(&*p));
                        tracing::error!(%msg, "built-in plugin rejected");
                        lock(&kernel.rejected).push(("?".into(), msg));
                    }
                }
            }
        }
        plugins.extend(cfg.plugins);
        let states = storage::load_plugin_states(&kernel.pool).await?;
        for p in plugins {
            match kernel.register_inner(Arc::from(p), Trust::Official, &states) {
                Ok(id) => kernel.claim_adopted(&id).await,
                Err(e) => tracing::error!(error = %e, "plugin rejected"),
            }
        }

        let weak = Arc::downgrade(&kernel);
        let signal = kernel.reconcile.clone();
        let reconciler = tokio::spawn(async move {
            loop {
                signal.notified().await;
                let Some(k) = weak.upgrade() else { return };
                let _g = k.ops.lock().await;
                k.reconcile_locked().await;
            }
        });
        lock(&kernel.background).push(reconciler.abort_handle());

        if cfg.autostart {
            let _g = kernel.ops.lock().await;
            kernel.reconcile_locked().await;
        }
        Ok(kernel)
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Slot>> {
        lock(&self.slots)
    }

    fn register_inner(
        &self,
        plugin: Arc<dyn Plugin>,
        trust: Trust,
        states: &HashMap<String, (bool, Value)>,
    ) -> Result<String> {
        let manifest = match catch_unwind(AssertUnwindSafe(|| plugin.manifest())) {
            Ok(m) => m,
            Err(p) => {
                let msg = format!("manifest panicked: {}", panic_message(&*p));
                lock(&self.rejected).push(("?".into(), msg.clone()));
                return Err(KernelError::InvalidManifest(msg).into());
            }
        };
        let id = manifest.id.clone();
        let reject = |msg: String| {
            lock(&self.rejected).push((id.clone(), msg.clone()));
            Err(anyhow::Error::from(KernelError::InvalidManifest(msg)))
        };
        if let Err(e) = manifest.check_trust(trust) {
            return reject(e.to_string());
        }
        let prefix = manifest.table_prefix();
        let mut slots = self.slots();
        if slots.contains_key(&id) {
            return reject(format!("plugin {id} is registered twice"));
        }
        if let Some(other) = slots.values().find(|s| s.shared.prefix == prefix) {
            return reject(format!(
                "plugin {id} has the same table prefix as {}",
                other.shared.id
            ));
        }
        let (enabled, config) = states
            .get(&id)
            .cloned()
            .unwrap_or((manifest.default_on, Value::Object(Default::default())));
        // Discovered → Resolved: the manifest parsed, the trust and prefix checks passed.
        slots.insert(
            id.clone(),
            Slot {
                plugin,
                shared: Arc::new(PluginShared::new(manifest)),
                trust,
                state: PluginState::Resolved,
                enabled,
                config,
                scope: None,
                failures: VecDeque::new(),
                auto_disabled: false,
                last_error: None,
            },
        );
        Ok(id)
    }

    /// Records the plugin's `[storage] adopt` tables in the ownership map. A table another plugin owns makes
    /// the registration fail: the plugin is removed and listed in [`Kernel::rejected`].
    async fn claim_adopted(&self, id: &str) {
        let adopt = match self.slots().get(id) {
            Some(s) if !s.shared.manifest.adopt.is_empty() => s.shared.manifest.adopt.clone(),
            _ => return,
        };
        let claims = crate::adopt::owner_claims(id, &adopt);
        if let Err(e) = storage::claim_tables(&self.pool, id, &claims).await {
            tracing::error!(plugin = %id, error = %e, "plugin rejected: adopted tables");
            self.slots().remove(id);
            lock(&self.rejected).push((id.to_string(), format!("{e:#}")));
        }
    }

    /// Registers a plugin at run time (WASM and process hosts). It starts if it was enabled before, or if its
    /// manifest says `default = "on"`.
    pub async fn register(&self, plugin: Box<dyn Plugin>, trust: Trust) -> Result<()> {
        let states = storage::load_plugin_states(&self.pool).await?;
        let _g = self.ops.lock().await;
        let id = self.register_inner(Arc::from(plugin), trust, &states)?;
        self.claim_adopted(&id).await;
        if !self.slots().contains_key(&id) {
            return Err(
                KernelError::Conflict(format!("{id}: an adopted table has another owner")).into(),
            );
        }
        self.reconcile_locked().await;
        Ok(())
    }

    /// Plugins refused at registration, with the reason.
    pub fn rejected(&self) -> Vec<(String, String)> {
        lock(&self.rejected).clone()
    }

    /// Enables a plugin. It goes `Active`, or `Waiting` while required services are missing. An `apply`
    /// failure is returned as an error and leaves the plugin `Failed`.
    pub async fn enable(&self, id: &str) -> Result<()> {
        let _g = self.ops.lock().await;
        {
            let mut slots = self.slots();
            let slot = slots
                .get_mut(id)
                .ok_or_else(|| KernelError::UnknownPlugin(id.into()))?;
            slot.enabled = true;
            slot.auto_disabled = false;
            slot.failures.clear();
            if !matches!(
                slot.state,
                PluginState::Active | PluginState::Waiting { .. }
            ) {
                slot.state = PluginState::Resolved;
            }
        }
        self.persist(id).await?;
        self.reconcile_locked().await;
        match self.state_of(id) {
            Some(PluginState::Failed { reason }) => Err(anyhow::anyhow!(reason)),
            _ => Ok(()),
        }
    }

    /// Disables a plugin and disposes everything it registered.
    pub async fn disable(&self, id: &str) -> Result<()> {
        let _g = self.ops.lock().await;
        let scope = {
            let mut slots = self.slots();
            let slot = slots
                .get_mut(id)
                .ok_or_else(|| KernelError::UnknownPlugin(id.into()))?;
            slot.enabled = false;
            slot.scope.take()
        };
        if let Some(s) = scope {
            s.dispose();
        }
        if let Some(slot) = self.slots().get_mut(id) {
            slot.state = PluginState::Stopped;
        }
        self.persist(id).await?;
        self.reconcile_locked().await;
        Ok(())
    }

    /// Stores a new configuration. An active plugin is re-applied on a fresh scope (`Reconfiguring`), and
    /// `settings.changed@1` is emitted.
    pub async fn configure(&self, id: &str, config: Value) -> Result<()> {
        if let Some(schema) = self.config_schema(id) {
            validate_config(&schema, &config)?;
        } else if !config.is_object() {
            return Err(KernelError::InvalidConfig(vec![
                "the configuration must be a JSON object".into(),
            ])
            .into());
        }
        let result = {
            let _g = self.ops.lock().await;
            let scope = {
                let mut slots = self.slots();
                let slot = slots
                    .get_mut(id)
                    .ok_or_else(|| KernelError::UnknownPlugin(id.into()))?;
                slot.config = config;
                if slot.state == PluginState::Active {
                    slot.state = PluginState::Reconfiguring;
                    slot.scope.take()
                } else {
                    None
                }
            };
            self.persist(id).await?;
            let mut result = Ok(());
            if let Some(s) = scope {
                s.dispose();
                if !self.activate(id).await {
                    if let Some(PluginState::Failed { reason }) = self.state_of(id) {
                        result = Err(anyhow::anyhow!(reason));
                    }
                }
                self.reconcile_locked().await;
            }
            result
        };
        self.emit(SettingsChanged {
            plugin: id.to_string(),
        })
        .await?;
        result
    }

    /// The configuration stored for a plugin.
    pub fn config(&self, id: &str) -> Option<Value> {
        self.slots().get(id).map(|s| s.config.clone())
    }

    /// The JSON Schema of a plugin's configuration ([`Plugin::config_schema`]).
    pub fn config_schema(&self, id: &str) -> Option<Value> {
        let plugin = self.slots().get(id).map(|s| s.plugin.clone())?;
        catch_unwind(AssertUnwindSafe(|| plugin.config_schema()))
            .ok()
            .flatten()
    }

    /// A registered plugin's manifest.
    pub fn manifest(&self, id: &str) -> Option<&'static Manifest> {
        self.slots().get(id).map(|s| s.shared.manifest)
    }

    /// Registered plugin ids, sorted.
    pub fn plugin_ids(&self) -> Vec<String> {
        self.slots().keys().cloned().collect()
    }

    /// The ownership map: adopted app table → owning plugin.
    pub async fn table_owners(&self) -> Result<Vec<(String, String)>> {
        storage::table_owners(&self.pool).await
    }

    pub fn status(&self) -> Vec<PluginStatus> {
        let now = Instant::now();
        let window = self.limits.failure_window;
        self.slots()
            .values()
            .map(|s| PluginStatus {
                id: s.shared.id.to_string(),
                name: s.shared.manifest.name.clone(),
                version: s.shared.manifest.version.clone(),
                kind: s.shared.manifest.kind,
                trust: s.trust,
                state: s.state.clone(),
                enabled: s.enabled,
                auto_disabled: s.auto_disabled,
                live_effects: s.shared.effects.get(),
                live_tasks: s.shared.live_tasks(),
                recent_failures: s
                    .failures
                    .iter()
                    .filter(|t| now.duration_since(**t) <= window)
                    .count(),
                last_error: s.last_error.clone(),
            })
            .collect()
    }

    pub fn state_of(&self, id: &str) -> Option<PluginState> {
        self.slots().get(id).map(|s| s.state.clone())
    }

    /// Stops every plugin without recording them as disabled, and flushes the audit log.
    /// Stops every plugin for good (a stopped plugin is not started again when the services it waited for come
    /// and go), flushes the audit trail and closes the plugins' database pool.
    pub async fn shutdown(&self) {
        let _g = self.ops.lock().await;
        self.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let scopes: Vec<Scope> = self
            .slots()
            .values_mut()
            .filter_map(|s| {
                if matches!(s.state, PluginState::Active | PluginState::Waiting { .. }) {
                    s.state = PluginState::Stopped;
                }
                s.scope.take()
            })
            .collect();
        for s in scopes {
            s.dispose();
        }
        self.audit.flush().await;
        self.plugin_pool.close().await;
    }

    async fn persist(&self, id: &str) -> Result<()> {
        let (enabled, config) = match self.slots().get(id) {
            Some(s) => (s.enabled, s.config.clone()),
            None => return Ok(()),
        };
        storage::save_plugin_state(&self.pool, id, enabled, &config).await
    }

    pub(crate) fn signal_reconcile(&self) {
        self.reconcile.notify_one();
    }

    /// Brings enabled plugins in line with the services present: start those whose required services are all
    /// there, send back to `Waiting` (effects disposed) those that lost one. Runs to a fixed point.
    async fn reconcile_locked(&self) {
        if self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let rounds = self.slots().len() * 2 + 4;
        for _ in 0..rounds {
            let mut changed = false;
            let ids: Vec<String> = self.slots().keys().cloned().collect();
            for id in ids {
                let (enabled, state, required) = match self.slots().get(&id) {
                    Some(s) => (
                        s.enabled,
                        s.state.clone(),
                        s.shared.manifest.inject.required.clone(),
                    ),
                    None => continue,
                };
                if !enabled {
                    continue;
                }
                let missing: Vec<String> = required
                    .into_iter()
                    .filter(|k| !self.services.has_kind(k))
                    .collect();
                match state {
                    PluginState::Active if !missing.is_empty() => {
                        let scope = self.slots().get_mut(&id).and_then(|s| s.scope.take());
                        if let Some(s) = scope {
                            s.dispose();
                        }
                        tracing::info!(plugin = %id, ?missing, "required service went away; waiting");
                        if let Some(s) = self.slots().get_mut(&id) {
                            s.state = PluginState::Waiting { missing };
                        }
                        changed = true;
                    }
                    PluginState::Resolved | PluginState::Waiting { .. } | PluginState::Stopped
                        if missing.is_empty() =>
                    {
                        self.activate(&id).await;
                        changed = true;
                    }
                    PluginState::Resolved | PluginState::Waiting { .. } | PluginState::Stopped => {
                        let next = PluginState::Waiting { missing };
                        if state != next {
                            if let Some(s) = self.slots().get_mut(&id) {
                                s.state = next;
                            }
                        }
                    }
                    _ => {}
                }
            }
            if !changed {
                return;
            }
        }
        tracing::warn!("reconcile did not settle");
    }

    /// Runs `apply` on a fresh root scope, on its own task, under `catch_unwind` and a timeout. Returns true when
    /// the plugin is `Active`. Must hold `ops`.
    async fn activate(&self, id: &str) -> bool {
        let Some((plugin, shared, config)) = self
            .slots()
            .get(id)
            .map(|s| (s.plugin.clone(), s.shared.clone(), s.config.clone()))
        else {
            return false;
        };
        let scope = Scope::root(shared.id.clone(), shared.effects.clone());
        let sh = shared.clone();
        // The first effect, so it is undone last: abort listener tasks still running.
        let _ = scope.add("in-flight tasks", move || sh.abort_inflight());
        if let Some(s) = self.slots().get_mut(id) {
            s.scope = Some(scope.clone());
        }
        let ctx = Ctx::new(shared.clone(), scope.clone(), self.me.clone());
        let task = tokio::spawn(
            AssertUnwindSafe(async move { plugin.apply(ctx, config).await }).catch_unwind(),
        );
        let abort = task.abort_handle();
        let outcome = match tokio::time::timeout(self.limits.apply_timeout, task).await {
            Ok(Ok(Ok(Ok(())))) => Ok(()),
            Ok(Ok(Ok(Err(e)))) => Err(format!("apply failed: {e:#}")),
            Ok(Ok(Err(p))) => Err(format!("apply panicked: {}", panic_message(&*p))),
            Ok(Err(e)) => Err(format!("apply task failed: {e}")),
            Err(_) => {
                abort.abort();
                Err(format!(
                    "apply timed out after {:?}",
                    self.limits.apply_timeout
                ))
            }
        };
        match outcome {
            Ok(()) => {
                if let Some(s) = self.slots().get_mut(id) {
                    if s.scope.as_ref().is_some_and(|x| x.same(&scope)) {
                        s.state = PluginState::Active;
                        return true;
                    }
                }
                scope.dispose();
                false
            }
            Err(reason) => {
                tracing::error!(plugin = %id, %reason, "plugin failed to start");
                let taken = self.slots().get_mut(id).and_then(|s| s.scope.take());
                if let Some(s) = taken {
                    s.dispose();
                }
                scope.dispose();
                if let Some(s) = self.slots().get_mut(id) {
                    s.state = PluginState::Failed {
                        reason: reason.clone(),
                    };
                }
                if !self.record_failure_locked(id, reason).await {
                    self.schedule_retry(id);
                }
                false
            }
        }
    }

    /// Records a failure; at the threshold within the window, the plugin is disabled. Must hold `ops`.
    async fn record_failure_locked(&self, id: &str, reason: String) -> bool {
        let now = Instant::now();
        let window = self.limits.failure_window;
        let threshold = self.limits.failure_threshold;
        let scope = {
            let mut slots = self.slots();
            let Some(s) = slots.get_mut(id) else {
                return false;
            };
            s.last_error = Some(reason.clone());
            s.failures.push_back(now);
            while s
                .failures
                .front()
                .is_some_and(|t| now.duration_since(*t) > window)
            {
                s.failures.pop_front();
            }
            if s.failures.len() < threshold || !s.enabled {
                return false;
            }
            s.enabled = false;
            s.auto_disabled = true;
            s.state = PluginState::Failed {
                reason: format!(
                    "auto-disabled after {} failures within {} s; last: {reason}",
                    s.failures.len(),
                    window.as_secs()
                ),
            };
            s.scope.take()
        };
        tracing::error!(plugin = %id, "plugin auto-disabled");
        if let Some(s) = scope {
            s.dispose();
        }
        if let Err(e) = self.persist(id).await {
            tracing::error!(plugin = %id, error = %e, "could not persist auto-disable");
        }
        true
    }

    /// Retries a failed `apply` later, unless the plugin was disabled or re-enabled meanwhile.
    fn schedule_retry(&self, id: &str) {
        let Some(me) = self.me.upgrade() else { return };
        let failures = self
            .slots()
            .get(id)
            .map(|s| s.failures.len())
            .unwrap_or(1)
            .max(1) as u32;
        let delay = self.limits.retry_delay * failures;
        let weak = self.me.clone();
        let id = id.to_string();
        let task = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let Some(k) = weak.upgrade() else { return };
            let _g = k.ops.lock().await;
            let retry = match k.slots().get_mut(&id) {
                Some(s)
                    if s.enabled
                        && !s.auto_disabled
                        && matches!(s.state, PluginState::Failed { .. }) =>
                {
                    s.state = PluginState::Resolved;
                    true
                }
                _ => false,
            };
            if retry {
                tracing::info!(plugin = %id, "retrying apply");
                k.reconcile_locked().await;
            }
        });
        let mut bg = lock(&me.background);
        bg.retain(|h| !h.is_finished());
        bg.push(task.abort_handle());
    }

    /// A failure outside `apply` (listener, task, scheduled job). Handled on its own task.
    pub(crate) fn report_failure(&self, id: &str, reason: String) {
        let Some(me) = self.me.upgrade() else { return };
        let id = id.to_string();
        tokio::spawn(async move {
            let _g = me.ops.lock().await;
            if me.record_failure_locked(&id, reason).await {
                me.reconcile_locked().await;
            }
        });
    }

    // ---- services provided by the app ----------------------------------------------------------------------

    /// Provides a service from the app (no plugin owns it). Plugins waiting for it start.
    pub fn provide<S: ?Sized + Service>(&self, name: &str, svc: Arc<S>) -> Result<()> {
        self.services.insert(None, name, svc)?;
        self.signal_reconcile();
        Ok(())
    }

    /// Withdraws an app or plugin service. Plugins that required it go back to `Waiting`.
    pub async fn withdraw<S: ?Sized + Service>(&self, name: &str) -> bool {
        let removed = self.services.remove_named::<S>(name);
        if removed {
            let _g = self.ops.lock().await;
            self.reconcile_locked().await;
        }
        removed
    }

    /// Every provider of a service, by name (the app's and the plugins').
    pub fn services_of<S: ?Sized + Service>(&self) -> Vec<(String, Arc<S>)> {
        self.services.all::<S>()
    }

    /// The default provider of a service, for the app.
    pub fn service<S: ?Sized + Service>(&self) -> Option<Arc<S>> {
        self.services.get::<S>()
    }

    /// The app's clock (see `KernelConfig::clock`).
    pub fn now_ms(&self) -> i64 {
        (self.clock)()
    }

    pub fn services(&self) -> Vec<ServiceInfo> {
        self.services.list()
    }

    /// A notification from the kernel itself to the owner (for example, a plugin was revoked and stopped), on
    /// every notification channel. `plugin` is set to `kernel`. Not rate-limited: the app sends these rarely.
    pub async fn notify_owner(
        &self,
        mut n: crate::services::Notification,
    ) -> Result<crate::NotifyReport> {
        n.plugin = "kernel".into();
        crate::notify::fan_out(self, &n).await
    }

    /// Holds the lifecycle lock (for the test harness: inspect state while nothing changes).
    pub(crate) async fn ops_lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.ops.lock().await
    }

    /// Reconciles; the caller holds [`Kernel::ops_lock`].
    pub(crate) async fn reconcile_held(&self) {
        self.reconcile_locked().await;
    }

    /// Waits until pending reconciliation (after services came or went) is done.
    pub async fn settle(&self) {
        let _g = self.ops.lock().await;
        self.reconcile_locked().await;
    }

    // ---- events from the app -------------------------------------------------------------------------------

    /// Broadcasts an event from the app (no permission check).
    pub async fn emit<E: Event>(&self, ev: E) -> Result<()> {
        self.emit_payload(E::NAME, E::VERSION, E::DURABLE, Payload::typed(ev), false)
            .await
    }

    /// Broadcasts and waits for every listener.
    pub async fn parallel<E: Event>(&self, ev: E) -> Result<()> {
        self.emit_payload(E::NAME, E::VERSION, E::DURABLE, Payload::typed(ev), true)
            .await
    }

    pub async fn emit_json(
        &self,
        name: &str,
        version: u32,
        durable: bool,
        payload: Value,
    ) -> Result<()> {
        self.emit_payload(name, version, durable, Payload::json(payload), false)
            .await
    }

    /// Every broadcast event (emit / parallel, from the app or plugins) as JSON. Slow receivers miss events
    /// (`RecvError::Lagged`); durable ones can be re-read from the log by `seq`. The app filters what it streams
    /// to the browser.
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<TappedEvent> {
        self.tap.subscribe()
    }

    /// May plugin `id` receive this tapped event, for its browser part? Only while the plugin is enabled, only
    /// events its manifest listens to, and with the same grant rule as kernel listeners: trade events need
    /// `read:trades`, and a filtered grant receives only its accounts' events ([`crate::stores::may_hear`]).
    /// The app's event stream tags each event with the plugins that may receive it, and the browser host hands
    /// it to those plugins only.
    pub fn may_receive(&self, id: &str, ev: &TappedEvent) -> bool {
        let slots = self.slots();
        let Some(slot) = slots.get(id) else {
            return false;
        };
        let m = slot.shared.manifest;
        slot.enabled
            && m.listens(&ev.event, ev.version)
            && crate::stores::may_hear(&m.grants, &ev.event, Some(&ev.payload))
    }

    pub async fn run_waterfall<E: Waterfall>(&self, v: E) -> Result<E> {
        Ok(self.waterfall_inner(v).await)
    }

    pub async fn ask<Q: Query>(&self, q: Q) -> Result<Option<Q::Answer>> {
        Ok(self.ask_inner(q).await)
    }

    pub(crate) async fn emit_payload(
        &self,
        name: &str,
        version: u32,
        durable: bool,
        payload: Payload,
        wait: bool,
    ) -> Result<()> {
        // A self-test event is never logged, whatever the event's definition says.
        let durable = durable && !payload.test;
        let seq = if durable {
            let json = (payload.to_json)(&*payload.any)
                .ok_or_else(|| anyhow::anyhow!("event {name}@{version} does not serialize"))?;
            Some(storage::append_event(&self.pool, name, version, &json).await?)
        } else {
            None
        };
        let payload_test = payload.test;
        // The tap serializes only when someone is subscribed, so emit stays cheap otherwise.
        if self.tap.receiver_count() > 0 {
            if let Some(payload) = (payload.to_json)(&*payload.any) {
                let event = TappedEvent {
                    event: name.to_string(),
                    version,
                    payload,
                    seq,
                    test: payload_test,
                };
                let _ = self.tap.send(event);
            }
        }
        let Some(listeners) = self.bus.listeners(name, version) else {
            return Ok(());
        };
        let key: Arc<str> = Arc::from(format!("{name}@{version}"));
        let timeout = self.limits.listener_timeout;
        let mut handles = Vec::with_capacity(if wait { listeners.len() } else { 0 });
        for l in listeners.iter() {
            if payload_test && !hears_tests(l.ctx.id()) {
                continue;
            }
            let l = l.clone();
            let payload = payload.clone();
            let key = key.clone();
            let weak = self.me.clone();
            // Durable events (the logged ones) reach each listener in log order.
            let ticket = seq.map(|_| l.order.ticket());
            let h = l.ctx.shared.clone().spawn_tracked(async move {
                if let Some(t) = ticket {
                    l.order.wait(t).await;
                }
                let _served = ticket.map(|_| Served(&l.order));
                if l.ctx.is_disposed() {
                    return;
                }
                let ctx = l.ctx.clone();
                let f = l.f.clone();
                let run = AssertUnwindSafe(async move { f(ctx, payload).await }).catch_unwind();
                match tokio::time::timeout(timeout, run).await {
                    Ok(Ok(())) => {
                        if let (Some(seq), Some(k)) = (seq, weak.upgrade()) {
                            if let Err(e) = storage::advance_cursor(&k.pool, l.ctx.id(), &key, seq).await {
                                tracing::warn!(plugin = %l.ctx.id(), error = %e, "cursor not saved");
                            }
                        }
                    }
                    Ok(Err(p)) => l.ctx.report_failure(format!("listener for {key} panicked: {}", panic_message(&*p))),
                    Err(_) => tracing::warn!(plugin = %l.ctx.id(), event = %key, "listener timed out"),
                }
            });
            if wait {
                handles.push(h);
            }
        }
        for h in handles {
            let _ = h.await;
        }
        Ok(())
    }

    pub(crate) async fn waterfall_inner<E: Waterfall>(&self, mut v: E) -> E {
        let steps = self.bus.steps::<E>();
        for s in steps.iter() {
            if s.ctx.is_disposed() {
                continue;
            }
            let backup = v.clone();
            let f = s.f.clone();
            let ctx = s.ctx.clone();
            let run = AssertUnwindSafe(async move { f(ctx, v, Next::new()).await }).catch_unwind();
            v = match tokio::time::timeout(self.limits.step_timeout, run).await {
                Ok(Ok(Ok(Step::Continue(n)))) => n,
                Ok(Ok(Ok(Step::Stop(n)))) => return n,
                Ok(Ok(Err(e))) => {
                    tracing::warn!(plugin = %s.ctx.id(), event = E::NAME, error = %e, "waterfall step failed; skipped");
                    backup
                }
                Ok(Err(p)) => {
                    s.ctx.report_failure(format!(
                        "waterfall step for {} panicked: {}",
                        E::NAME,
                        panic_message(&*p)
                    ));
                    backup
                }
                Err(_) => {
                    tracing::warn!(plugin = %s.ctx.id(), event = E::NAME, "waterfall step timed out; skipped");
                    backup
                }
            };
        }
        v
    }

    pub(crate) async fn ask_inner<Q: Query>(&self, q: Q) -> Option<Q::Answer> {
        let q = Arc::new(q);
        let answerers = self.bus.answerers::<Q>();
        for a in answerers.iter() {
            if a.ctx.is_disposed() {
                continue;
            }
            let f = a.f.clone();
            let ctx = a.ctx.clone();
            let q = q.clone();
            let run = AssertUnwindSafe(async move { f(ctx, q).await }).catch_unwind();
            match tokio::time::timeout(self.limits.step_timeout, run).await {
                Ok(Ok(Some(ans))) => return Some(ans),
                Ok(Ok(None)) => {}
                Ok(Err(p)) => {
                    a.ctx.report_failure(format!(
                        "answer for {} panicked: {}",
                        Q::NAME,
                        panic_message(&*p)
                    ));
                }
                Err(_) => {
                    tracing::warn!(plugin = %a.ctx.id(), event = Q::NAME, "answer timed out; skipped")
                }
            }
        }
        None
    }

    pub(crate) async fn replay_for(
        &self,
        ctx: &Ctx,
        name: &str,
        version: u32,
        from: Option<i64>,
    ) -> Result<usize> {
        let key = format!("{name}@{version}");
        let mut after = match from {
            Some(s) => s,
            None => storage::cursor(&self.pool, ctx.id(), &key)
                .await?
                .unwrap_or(0),
        };
        let mut delivered = 0;
        loop {
            let rows = storage::events_after(&self.pool, name, version, after, 500).await?;
            if rows.is_empty() {
                return Ok(delivered);
            }
            for (seq, json) in rows {
                after = seq;
                let mine: Vec<_> = self
                    .bus
                    .listeners(name, version)
                    .map(|ls| {
                        ls.iter()
                            .filter(|l| l.ctx.id() == ctx.id() && !l.ctx.is_disposed())
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                let payload = Payload::json(json);
                for l in mine {
                    let f = l.f.clone();
                    let lctx = l.ctx.clone();
                    let p = payload.clone();
                    let run = AssertUnwindSafe(async move { f(lctx, p).await }).catch_unwind();
                    match tokio::time::timeout(self.limits.listener_timeout, run).await {
                        Ok(Ok(())) => {}
                        Ok(Err(p)) => {
                            ctx.report_failure(format!(
                                "listener for {key} panicked: {}",
                                panic_message(&*p)
                            ));
                        }
                        Err(_) => {
                            tracing::warn!(plugin = %ctx.id(), event = %key, "replayed listener timed out")
                        }
                    }
                }
                storage::advance_cursor(&self.pool, ctx.id(), &key, seq).await?;
                delivered += 1;
            }
        }
    }

    // ---- HTTP ----------------------------------------------------------------------------------------------

    /// The live router: `/api/p/<id>/…` and `/hook/<id>/…`. Plugin routes come and go with their effects.
    pub fn router(&self) -> axum::Router {
        crate::http::router(self.me.clone())
    }

    /// Creates (or replaces) a plugin's hook token and returns it. Only its SHA-256 is stored.
    pub async fn rotate_hook_token(&self, id: &str) -> Result<String> {
        if !self.slots().contains_key(id) {
            return Err(KernelError::UnknownPlugin(id.into()).into());
        }
        self.mounts.rotate_token(&self.pool, id).await
    }

    pub async fn clear_hook_token(&self, id: &str) -> Result<()> {
        self.mounts.clear_token(&self.pool, id).await
    }

    /// Does the plugin have a hook token?
    pub fn has_hook_token(&self, id: &str) -> bool {
        self.mounts.has_token(id)
    }

    /// Hands `req` to the plugin's hook router as if it came to `/hook/<id>/<path>`, without the token check.
    /// For app routes that authenticated the caller themselves (aliases of old hook paths); the body cap and the
    /// rate limit still apply. 404 when the plugin has no hook mounted (not enabled).
    pub async fn call_hook(
        &self,
        id: &str,
        req: axum::extract::Request,
    ) -> axum::response::Response {
        crate::http::call_hook(self.me.clone(), id, req).await
    }

    // ---- storage -------------------------------------------------------------------------------------------

    /// Drops the plugin's tables and deletes its KV, migrations, cursors, settings and hook token. The plugin
    /// must not be running. Returns the dropped tables and views. Audit entries and the event log stay.
    /// The plugin's applied migrations, oldest first, and whether each can be undone.
    pub async fn applied_migrations(&self, id: &str) -> Result<Vec<storage::AppliedMigration>> {
        storage::applied_migrations(&self.pool, id).await
    }

    /// Undoes the plugin's migrations above `keep_through` with their down scripts (for a rollback to an older
    /// version), newest first, in one transaction, under the plugin's table namespace. The plugin must be
    /// stopped. If any of them is irreversible nothing changes and a `Conflict` names them.
    pub async fn revert_migrations(&self, id: &str, keep_through: i64) -> Result<Vec<i64>> {
        let _g = self.ops.lock().await;
        let ns = {
            let slots = self.slots();
            let slot = slots
                .get(id)
                .ok_or_else(|| KernelError::UnknownPlugin(id.into()))?;
            if slot.scope.is_some() {
                return Err(
                    KernelError::Conflict(format!("{id} is running; disable it first")).into(),
                );
            }
            slot.shared.namespace.clone()
        };
        let done =
            storage::revert_migrations(&self.pool, &self.plugin_pool, id, ns, keep_through).await?;
        if !done.is_empty() {
            tracing::warn!(plugin = %id, versions = ?done, "plugin migrations undone");
        }
        Ok(done)
    }

    pub async fn purge_data(&self, id: &str) -> Result<Vec<String>> {
        let _g = self.ops.lock().await;
        let prefix = {
            let slots = self.slots();
            let slot = slots
                .get(id)
                .ok_or_else(|| KernelError::UnknownPlugin(id.into()))?;
            if slot.scope.is_some() {
                return Err(
                    KernelError::Conflict(format!("{id} is running; disable it first")).into(),
                );
            }
            slot.shared.prefix.clone()
        };
        let dropped = storage::purge(&self.pool, &self.plugin_pool, id, &prefix).await?;
        self.mounts.forget_token(id);
        if let Some(s) = self.slots().get_mut(id) {
            s.config = Value::Object(Default::default());
        }
        Ok(dropped)
    }

    /// Disables and unregisters a plugin; with `drop_data`, purges its data too.
    pub async fn uninstall(&self, id: &str, drop_data: bool) -> Result<Vec<String>> {
        self.disable(id).await?;
        let dropped = if drop_data {
            self.purge_data(id).await?
        } else {
            Vec::new()
        };
        let _g = self.ops.lock().await;
        self.slots().remove(id);
        Ok(dropped)
    }

    // ---- audit ---------------------------------------------------------------------------------------------

    /// Recent audit entries, newest first.
    pub async fn audit_log(&self, plugin: Option<&str>, limit: i64) -> Result<Vec<AuditEntry>> {
        self.audit.flush().await;
        crate::audit::query(&self.pool, plugin, limit).await
    }

    /// Audit entries since `since_ms`, newest first.
    pub async fn audit_since(
        &self,
        plugin: Option<&str>,
        since_ms: i64,
        limit: i64,
    ) -> Result<Vec<AuditEntry>> {
        self.audit.flush().await;
        crate::audit::query_since(&self.pool, plugin, since_ms, limit).await
    }

    pub async fn flush_audit(&self) {
        self.audit.flush().await;
    }

    // ---- introspection (plugin manager, tests) -------------------------------------------------------------

    /// Live effects of a plugin, over all its scopes.
    pub fn live_effects(&self, id: &str) -> usize {
        self.slots()
            .get(id)
            .map(|s| s.shared.effects.get())
            .unwrap_or(0)
    }

    /// Live tasks of a plugin (spawned, scheduled and listener tasks).
    pub fn live_tasks(&self, id: &str) -> usize {
        self.slots()
            .get(id)
            .map(|s| s.shared.live_tasks())
            .unwrap_or(0)
    }

    /// Labels of a plugin's live effects.
    pub fn effects(&self, id: &str) -> Vec<String> {
        self.slots()
            .get(id)
            .and_then(|s| s.scope.as_ref().map(|sc| sc.describe()))
            .unwrap_or_default()
    }

    /// Mounted routers of a plugin: (api, hook).
    pub fn mounted(&self, id: &str) -> (usize, usize) {
        self.mounts.count(id)
    }

    /// Listeners, waterfall steps and answerers of a plugin.
    pub fn handlers(&self, id: &str) -> usize {
        self.bus.count_for(id)
    }

    /// The app database pool.
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }
}

/// Serves the next ticket when a durable handler finishes (or its task is dropped).
struct Served<'a>(&'a crate::bus::InOrder);

impl Drop for Served<'_> {
    fn drop(&mut self) {
        self.0.done();
    }
}
