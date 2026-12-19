//! `Ctx`: what a plugin gets in `apply`. Every registration is an effect on the ctx's scope.

use std::any::TypeId;
use std::collections::VecDeque;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use futures_util::FutureExt;
use serde_json::Value;
use tokio::task::{AbortHandle, JoinHandle};

use crate::audit::Audit;
use crate::bus::{
    AnswerFn, Event, Listener, Ordered, Payload, Query, StepFn, Waterfall, WaterfallFn,
};
use crate::effects::{EffectCounter, Scope};
use crate::egress::EgressClient;
use crate::error::{KernelError, Result};
use crate::http::HookLimits;
use crate::kernel::Kernel;
use crate::llm::LlmGateway;
use crate::manifest::Manifest;
use crate::notify::Notifier;
use crate::permissions::{Grants, Permission, RouteKind};
use crate::services::Service;
use crate::storage::{Kv, PluginDb};
use crate::vault::VaultHandle;
use crate::BoxFuture;

/// Per-plugin state shared by all its ctxs, across activations.
pub(crate) struct PluginShared {
    pub id: Arc<str>,
    pub manifest: &'static Manifest,
    pub prefix: String,
    /// Prefix plus adopted tables, for the SQL checks.
    pub namespace: Arc<crate::storage::Namespace>,
    pub effects: Arc<EffectCounter>,
    pub tasks: Arc<AtomicUsize>,
    pub inflight: Mutex<Vec<AbortHandle>>,
    pub notify_window: Mutex<VecDeque<tokio::time::Instant>>,
    pub llm_window: Mutex<VecDeque<tokio::time::Instant>>,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl PluginShared {
    pub(crate) fn new(manifest: &'static Manifest) -> PluginShared {
        PluginShared {
            id: Arc::from(manifest.id.as_str()),
            manifest,
            prefix: manifest.table_prefix(),
            namespace: Arc::new(crate::storage::Namespace::new(
                manifest.table_prefix(),
                &crate::adopt::sql_tables(&manifest.adopt),
            )),
            effects: Arc::new(EffectCounter::default()),
            tasks: Arc::new(AtomicUsize::new(0)),
            inflight: Mutex::new(Vec::new()),
            notify_window: Mutex::new(VecDeque::new()),
            llm_window: Mutex::new(VecDeque::new()),
        }
    }

    /// Spawns a task counted against this plugin. In-flight tasks are aborted when the plugin's root scope goes.
    pub(crate) fn spawn_tracked<F>(&self, fut: F) -> JoinHandle<()>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let guard = TaskGuard::new(self.tasks.clone());
        let handle = tokio::spawn(async move {
            let _guard = guard;
            fut.await;
        });
        let mut inflight = lock(&self.inflight);
        if inflight.len() >= 64 {
            inflight.retain(|h| !h.is_finished());
        }
        inflight.push(handle.abort_handle());
        handle
    }

    pub(crate) fn abort_inflight(&self) {
        for h in std::mem::take(&mut *lock(&self.inflight)) {
            h.abort();
        }
    }

    pub(crate) fn live_tasks(&self) -> usize {
        self.tasks.load(Ordering::SeqCst)
    }
}

/// Counts a live task; the count drops when the future is dropped (finished or aborted).
pub(crate) struct TaskGuard(Arc<AtomicUsize>);

impl TaskGuard {
    pub(crate) fn new(c: Arc<AtomicUsize>) -> TaskGuard {
        c.fetch_add(1, Ordering::SeqCst);
        TaskGuard(c)
    }
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) fn panic_message(p: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".to_string()
    }
}

/// The plugin's handle on the kernel: plugin id, effect scope, kernel and granted permissions.
#[derive(Clone)]
pub struct Ctx {
    pub(crate) shared: Arc<PluginShared>,
    pub(crate) scope: Scope,
    pub(crate) kernel: Weak<Kernel>,
}

impl Ctx {
    pub(crate) fn new(shared: Arc<PluginShared>, scope: Scope, kernel: Weak<Kernel>) -> Ctx {
        Ctx {
            shared,
            scope,
            kernel,
        }
    }

    pub fn id(&self) -> &str {
        &self.shared.id
    }

    pub fn manifest(&self) -> &'static Manifest {
        self.shared.manifest
    }

    pub fn grants(&self) -> &'static Grants {
        &self.shared.manifest.grants
    }

    /// This ctx's effect scope.
    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    pub(crate) fn kernel(&self) -> Result<Arc<Kernel>> {
        self.kernel
            .upgrade()
            .ok_or_else(|| KernelError::Unavailable("the kernel has shut down".into()).into())
    }

    /// A ctx on a child scope. Dispose it on its own with [`Ctx::dispose`], or it goes with this one.
    pub fn child(&self) -> Result<Ctx> {
        Ok(Ctx {
            shared: self.shared.clone(),
            scope: self.scope.child()?,
            kernel: self.kernel.clone(),
        })
    }

    /// Undoes everything registered on this ctx's scope (and its children).
    pub fn dispose(&self) {
        self.scope.dispose();
    }

    pub fn is_disposed(&self) -> bool {
        self.scope.is_disposed()
    }

    // ---- permissions ---------------------------------------------------------------------------------------

    /// Writes a denied audit entry and returns [`KernelError::PermissionDenied`].
    pub(crate) fn deny(&self, permission: impl Into<String>) -> anyhow::Error {
        let permission = permission.into();
        tracing::warn!(plugin = %self.id(), %permission, "permission denied");
        if let Some(k) = self.kernel.upgrade() {
            k.audit.record(self.id(), &permission, false);
        }
        KernelError::PermissionDenied {
            plugin: self.id().to_string(),
            permission,
        }
        .into()
    }

    pub(crate) fn allow(&self, permission: &str) {
        if let Some(k) = self.kernel.upgrade() {
            k.audit.record(self.id(), permission, true);
        }
    }

    /// Fails with `PermissionDenied` (audited) unless `p` is granted.
    pub fn require(&self, p: &Permission) -> Result<()> {
        if self.grants().has(p) {
            Ok(())
        } else {
            Err(self.deny(p.to_string()))
        }
    }

    // ---- effects -------------------------------------------------------------------------------------------

    /// Runs `start` and records `stop(value)` as its undo.
    pub fn effect<T: Send + 'static>(
        &self,
        start: impl FnOnce() -> Result<T>,
        stop: impl FnOnce(T) + Send + 'static,
    ) -> Result<()> {
        let v = start()?;
        self.scope.add("effect", move || stop(v))?;
        Ok(())
    }

    /// Spawns a task that is aborted when the scope is disposed. A panic in it counts as a plugin failure.
    pub fn spawn(&self, fut: impl Future<Output = ()> + Send + 'static) {
        let me = self.clone();
        let effect = Arc::new(OnceLock::new());
        let effect2 = effect.clone();
        let scope = self.scope.clone();
        let guard = TaskGuard::new(self.shared.tasks.clone());
        let handle = tokio::spawn(async move {
            let _guard = guard;
            if let Err(p) = AssertUnwindSafe(fut).catch_unwind().await {
                me.report_failure(format!("task panicked: {}", panic_message(&*p)));
            }
            if let Some(id) = effect2.get() {
                scope.forget(*id);
            }
        });
        let abort = handle.abort_handle();
        if let Ok(id) = self.scope.add("task", move || abort.abort()) {
            let _ = effect.set(id);
            if handle.is_finished() {
                self.scope.forget(id);
            }
        }
    }

    /// Runs `f` every `period` (first run after one period) until the scope is disposed. Runs never overlap.
    pub fn every(
        &self,
        period: Duration,
        f: impl Fn(Ctx) -> BoxFuture<'static, ()> + Send + Sync + 'static,
    ) {
        let me = self.clone();
        self.spawn(async move {
            let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                let run = AssertUnwindSafe(f(me.clone())).catch_unwind();
                if let Err(p) = run.await {
                    me.report_failure(format!("scheduled job panicked: {}", panic_message(&*p)));
                }
            }
        });
    }

    pub(crate) fn report_failure(&self, reason: String) {
        tracing::error!(plugin = %self.id(), %reason, "plugin failure");
        if let Some(k) = self.kernel.upgrade() {
            k.report_failure(self.id(), reason);
        }
    }

    // ---- HTTP ----------------------------------------------------------------------------------------------

    /// Mounts `r` under `/api/p/<id>/`, behind the owner's session. Needs `route:api`.
    pub fn route(&self, r: axum::Router<()>) -> Result<()> {
        self.mount(RouteKind::Api, r, HookLimits::default())
    }

    /// Mounts `r` under `/hook/<id>/`, public but limited by token, body cap and rate. Needs `route:hook`.
    pub fn hook(&self, r: axum::Router<()>, limits: HookLimits) -> Result<()> {
        self.mount(RouteKind::Hook, r, limits)
    }

    fn mount(&self, kind: RouteKind, r: axum::Router<()>, limits: HookLimits) -> Result<()> {
        let perm = Permission::Route { route: kind };
        self.require(&perm)?;
        let k = self.kernel()?;
        let id = k.mounts.mount(kind, self.id(), r, limits)?;
        let weak = self.kernel.clone();
        let plugin = self.shared.id.clone();
        self.scope.add(format!("{perm}"), move || {
            if let Some(k) = weak.upgrade() {
                k.mounts.unmount(kind, &plugin, id);
            }
        })?;
        self.allow(&perm.to_string());
        Ok(())
    }

    // ---- services ------------------------------------------------------------------------------------------

    /// Provides a service under `name`. The manifest must list `kind:name` (or `kind`) in `[provides]`.
    pub fn provide<S: ?Sized + Service>(&self, name: &str, svc: Arc<S>) -> Result<()> {
        if !self.manifest().may_provide(S::NAME, name) {
            return Err(self.deny(format!("provide:{}:{name}", S::NAME)));
        }
        let k = self.kernel()?;
        let seq = k.services.insert(Some(self.shared.id.clone()), name, svc)?;
        let weak = self.kernel.clone();
        let owned = name.to_string();
        let added = self
            .scope
            .add(format!("service {}:{name}", S::NAME), move || {
                if let Some(k) = weak.upgrade() {
                    k.services.remove(TypeId::of::<S>(), &owned, seq);
                    k.signal_reconcile();
                }
            });
        k.signal_reconcile();
        added?;
        Ok(())
    }

    fn may_inject<S: ?Sized + Service>(&self) -> bool {
        // Notes and plans hold the owner's words: plugins read them through `ctx.journal()`, which applies the
        // grants and masks account labels.
        if crate::journal::FACADE_ONLY.contains(&S::NAME) {
            let _ = self.deny(format!(
                "inject:{} (read it through ctx.journal())",
                S::NAME
            ));
            return false;
        }
        if !self.manifest().inject.allows(S::NAME) {
            let _ = self.deny(format!("inject:{}", S::NAME));
            return false;
        }
        // A service of a readable kind (`health`, `notes`, ...) also needs `read:<kind>`.
        if crate::permissions::READ_OBJECTS.contains(&S::NAME)
            && !self.grants().allows_read(S::NAME, None)
        {
            let _ = self.deny(format!("read:{}", S::NAME));
            return false;
        }
        // A service that changes an object (`health.link`) needs `read:` and `write:` on it.
        if let Some((_, object)) = crate::stores::WRITE_SERVICES
            .iter()
            .find(|(kind, _)| *kind == S::NAME)
        {
            for p in [
                Permission::Read {
                    object: object.to_string(),
                    accounts: None,
                },
                Permission::Write {
                    object: object.to_string(),
                },
            ] {
                if !self.grants().has(&p) {
                    let _ = self.deny(p.to_string());
                    return false;
                }
            }
        }
        true
    }

    /// The default provider of `S`. `None` when there is none, or when the manifest does not list the kind in
    /// `[inject]` (that is audited as a denial).
    pub fn get<S: ?Sized + Service>(&self) -> Option<Arc<S>> {
        if !self.may_inject::<S>() {
            return None;
        }
        self.kernel.upgrade()?.services.get::<S>()
    }

    pub fn get_named<S: ?Sized + Service>(&self, name: &str) -> Option<Arc<S>> {
        if !self.may_inject::<S>() {
            return None;
        }
        self.kernel.upgrade()?.services.get_named::<S>(name)
    }

    pub fn all<S: ?Sized + Service>(&self) -> Vec<(String, Arc<S>)> {
        if !self.may_inject::<S>() {
            return Vec::new();
        }
        self.kernel
            .upgrade()
            .map(|k| k.services.all::<S>())
            .unwrap_or_default()
    }

    // ---- events --------------------------------------------------------------------------------------------

    /// Listens to `E`. The manifest must list `E` in `[events] listen`. Each delivery runs on its own task with
    /// a timeout; a panic counts as a plugin failure.
    pub fn on<E: Event>(
        &self,
        f: impl Fn(Ctx, Arc<E>) -> BoxFuture<'static, ()> + Send + Sync + 'static,
    ) -> Result<()> {
        if !self.manifest().listens(E::NAME, E::VERSION) {
            return Err(self.deny(format!("listen:{}@{}", E::NAME, E::VERSION)));
        }
        self.may_hear(E::NAME)?;
        let f = Arc::new(f);
        self.add_listener(
            E::NAME,
            E::VERSION,
            Arc::new(move |ctx, p: Payload| match p.get::<E>() {
                Some(ev) => f(ctx, ev),
                None => {
                    tracing::warn!(event = E::NAME, "payload does not decode for this listener");
                    Box::pin(async {})
                }
            }),
        )
    }

    /// Listens to `name@version` as JSON (for WASM and process hosts).
    pub fn on_json(
        &self,
        name: &str,
        version: u32,
        f: impl Fn(Ctx, Arc<Value>) -> BoxFuture<'static, ()> + Send + Sync + 'static,
    ) -> Result<()> {
        if !self.manifest().listens(name, version) {
            return Err(self.deny(format!("listen:{name}@{version}")));
        }
        self.may_hear(name)?;
        let f = Arc::new(f);
        self.add_listener(
            name,
            version,
            Arc::new(move |ctx, p: Payload| match p.get_json() {
                Some(v) => f(ctx, v),
                None => Box::pin(async {}),
            }),
        )
    }

    /// Events that carry trade data need `read:trades`; journal events also need `read:notes` or `read:plans`.
    fn may_hear(&self, name: &str) -> Result<()> {
        if crate::stores::TRADE_EVENTS.contains(&name)
            && crate::stores::trade_scope(self.grants()).is_none()
        {
            return Err(self.deny("read:trades"));
        }
        if let Some((_, object)) = crate::stores::JOURNAL_EVENTS
            .iter()
            .find(|(e, _)| *e == name)
        {
            if !self.grants().allows_read(object, None) {
                return Err(self.deny(format!("read:{object}")));
            }
        }
        Ok(())
    }

    fn add_listener(&self, name: &str, version: u32, f: crate::bus::ListenerFn) -> Result<()> {
        // A filtered `read:trades` grant hears only its accounts' trade events.
        let filtered = crate::stores::TRADE_EVENTS.contains(&name)
            && crate::stores::trade_scope(self.grants())
                .flatten()
                .is_some();
        let f: crate::bus::ListenerFn = if filtered {
            let grants = self.grants();
            let owned: Arc<str> = Arc::from(name);
            Arc::new(move |ctx: Ctx, p: Payload| {
                if crate::stores::may_hear(grants, &owned, p.get_json().as_deref()) {
                    f(ctx, p)
                } else {
                    Box::pin(async {})
                }
            })
        } else {
            f
        };
        let k = self.kernel()?;
        let id = k.bus.next_id();
        k.bus.add_listener(
            name,
            version,
            Listener {
                id,
                ctx: self.clone(),
                f,
                order: Default::default(),
            },
        );
        let weak = self.kernel.clone();
        let owned = name.to_string();
        self.scope
            .add(format!("listen {name}@{version}"), move || {
                if let Some(k) = weak.upgrade() {
                    k.bus.remove_listener(&owned, version, id);
                }
            })?;
        Ok(())
    }

    /// Joins the `E` waterfall at `prio` (lower runs first). The manifest must list `E` in `[events] waterfall`.
    pub fn waterfall<E: Waterfall>(&self, prio: i32, f: impl WaterfallFn<E>) -> Result<()> {
        if !self.manifest().joins_waterfall(E::NAME, E::VERSION) {
            return Err(self.deny(format!("waterfall:{}@{}", E::NAME, E::VERSION)));
        }
        let k = self.kernel()?;
        let id = k.bus.next_id();
        let f: StepFn<E> = Arc::new(f);
        k.bus.add_step::<E>(Ordered {
            id,
            prio,
            ctx: self.clone(),
            f,
        });
        let weak = self.kernel.clone();
        self.scope
            .add(format!("waterfall {}@{}", E::NAME, E::VERSION), move || {
                if let Some(k) = weak.upgrade() {
                    k.bus.remove_step::<E>(id);
                }
            })?;
        Ok(())
    }

    /// Answers `Q` at `prio` (lower asked first). The manifest must list `Q` in `[events] answer`.
    pub fn answer<Q: Query>(
        &self,
        prio: i32,
        f: impl Fn(Ctx, Arc<Q>) -> BoxFuture<'static, Option<Q::Answer>> + Send + Sync + 'static,
    ) -> Result<()> {
        if !self.manifest().answers(Q::NAME, Q::VERSION) {
            return Err(self.deny(format!("answer:{}@{}", Q::NAME, Q::VERSION)));
        }
        let k = self.kernel()?;
        let id = k.bus.next_id();
        let f: AnswerFn<Q> = Arc::new(f);
        k.bus.add_answer::<Q>(Ordered {
            id,
            prio,
            ctx: self.clone(),
            f,
        });
        let weak = self.kernel.clone();
        self.scope
            .add(format!("answer {}@{}", Q::NAME, Q::VERSION), move || {
                if let Some(k) = weak.upgrade() {
                    k.bus.remove_answer::<Q>(id);
                }
            })?;
        Ok(())
    }

    fn may_emit(&self, name: &str, version: u32) -> Result<()> {
        if self.manifest().emits(name, version) {
            Ok(())
        } else {
            Err(self.deny(format!("emit:{name}@{version}")))
        }
    }

    /// Broadcasts `ev` and returns once listeners are started. Durable events are logged first.
    pub async fn emit<E: Event>(&self, ev: E) -> Result<()> {
        self.may_emit(E::NAME, E::VERSION)?;
        self.kernel()?
            .emit_payload(E::NAME, E::VERSION, E::DURABLE, Payload::typed(ev), false)
            .await
    }

    /// Broadcasts `ev` and waits for every listener (each under its own timeout).
    pub async fn parallel<E: Event>(&self, ev: E) -> Result<()> {
        self.may_emit(E::NAME, E::VERSION)?;
        self.kernel()?
            .emit_payload(E::NAME, E::VERSION, E::DURABLE, Payload::typed(ev), true)
            .await
    }

    /// Broadcasts a JSON event (for WASM and process hosts). `durable` must match the event's definition.
    pub async fn emit_json(
        &self,
        name: &str,
        version: u32,
        durable: bool,
        payload: Value,
    ) -> Result<()> {
        self.may_emit(name, version)?;
        self.kernel()?
            .emit_payload(name, version, durable, Payload::json(payload), false)
            .await
    }

    /// Runs the `E` waterfall. The manifest must list `E` in `[events] emit`.
    pub async fn run_waterfall<E: Waterfall>(&self, v: E) -> Result<E> {
        self.may_emit(E::NAME, E::VERSION)?;
        Ok(self.kernel()?.waterfall_inner(v).await)
    }

    /// Asks `Q`; the first answer by prio wins. The manifest must list `Q` in `[events] emit`.
    pub async fn ask<Q: Query>(&self, q: Q) -> Result<Option<Q::Answer>> {
        self.may_emit(Q::NAME, Q::VERSION)?;
        Ok(self.kernel()?.ask_inner(q).await)
    }

    /// Re-delivers durable `E` events to this plugin's `E` listeners, from `from` (exclusive) or, with `None`,
    /// from the plugin's cursor. Returns how many events were delivered.
    pub async fn replay<E: Event>(&self, from: Option<i64>) -> Result<usize> {
        if !self.manifest().listens(E::NAME, E::VERSION) {
            return Err(self.deny(format!("listen:{}@{}", E::NAME, E::VERSION)));
        }
        self.kernel()?
            .replay_for(self, E::NAME, E::VERSION, from)
            .await
    }

    // ---- facilities ----------------------------------------------------------------------------------------

    /// The plugin's own tables (`p_<id>__*`) and migrations.
    pub fn db(&self) -> PluginDb {
        PluginDb::new(self.clone())
    }

    /// The plugin's key-value store.
    pub fn kv(&self) -> Kv {
        Kv::new(self.clone())
    }

    /// HTTPS egress to the manifest's hosts.
    pub fn http(&self) -> EgressClient {
        EgressClient::new(self.clone())
    }

    /// WebSocket egress with the same rules as [`Ctx::http`] (`wss://` to `net:` hosts only).
    pub fn ws(&self) -> crate::ws::WsClient {
        crate::ws::WsClient::new(self.clone())
    }

    /// The write side of trade storage (`write:trades`, official `sync.history` only).
    pub fn trade_writer(&self) -> crate::trade_write::TradeWrites {
        crate::trade_write::TradeWrites::new(self.clone())
    }

    /// Signing with secrets the plugin never sees.
    pub fn vault(&self) -> VaultHandle {
        VaultHandle::new(self.clone())
    }

    /// Model requests through the privacy filter.
    pub fn llm(&self) -> LlmGateway {
        LlmGateway::new(self.clone())
    }

    /// Read-only access to this plugin's rows of an adopted app table (`[storage] adopt`).
    pub fn adopted(&self, table: &str) -> Result<crate::adopt::Adopted> {
        crate::adopt::Adopted::open(self, table)
    }

    /// SMTP submission with the egress rules (see [`crate::SmtpClient`]).
    pub fn smtp(&self) -> crate::smtp::SmtpClient {
        crate::smtp::SmtpClient::new(self.clone())
    }

    /// Notifications to the owner.
    pub fn notify(&self) -> Notifier {
        Notifier::new(self.clone())
    }

    /// Trips, fills and live positions, as far as `read:trades` allows; labels masked without
    /// `read:accounts.labels`.
    pub fn trades(&self) -> crate::stores::Trades {
        crate::stores::Trades::new(self.clone())
    }

    /// Notes, plans, rules, alerts and the live view, as far as the grants allow (see [`crate::Journal`]).
    pub fn journal(&self) -> crate::journal::Journal {
        crate::journal::Journal::new(self.clone())
    }

    /// A row of the app's `settings` table this official plugin took over (see `legacy::SETTINGS_ROWS`).
    pub fn legacy_setting(&self, key: &str) -> Result<crate::legacy::LegacySetting> {
        crate::legacy::LegacySetting::open(self, key)
    }

    /// The account list (`read:accounts`); labels masked without `read:accounts.labels`.
    pub fn accounts(&self) -> crate::stores::Accounts {
        crate::stores::Accounts::new(self.clone())
    }

    /// Serves `POST /api/p/<id>/rpc/<method>` for the plugin's browser part: a JSON body in, the handler's
    /// JSON out. The method must be listed in `[client] remote`, and the plugin needs `route:api`. A handler
    /// error becomes `{"error": …}` with 403 for a permission denial, 400 for a bad configuration or input
    /// (`KernelError::InvalidConfig`), and 500 otherwise.
    pub fn rpc<F, Fut>(&self, method: &str, f: F) -> Result<()>
    where
        F: Fn(Ctx, Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value>> + Send + 'static,
    {
        if !crate::manifest::valid_rpc_method(method) || !self.manifest().has_remote(method) {
            return Err(self.deny(format!("rpc:{method}")));
        }
        let me = self.clone();
        let f = Arc::new(f);
        let handler = move |body: axum::body::Bytes| {
            let (me, f) = (me.clone(), f.clone());
            async move {
                use axum::http::StatusCode;
                use axum::response::IntoResponse;
                let args: Value = if body.iter().all(u8::is_ascii_whitespace) {
                    Value::Null
                } else {
                    match serde_json::from_slice(&body) {
                        Ok(v) => v,
                        Err(e) => return (
                            StatusCode::BAD_REQUEST,
                            axum::Json(
                                serde_json::json!({"error": format!("the body must be JSON: {e}")}),
                            ),
                        )
                            .into_response(),
                    }
                };
                if me.is_disposed() {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        axum::Json(serde_json::json!({"error": "the plugin stopped"})),
                    )
                        .into_response();
                }
                match f(me, args).await {
                    Ok(v) => axum::Json(v).into_response(),
                    Err(e) => {
                        let code = match KernelError::of(&e) {
                            Some(KernelError::PermissionDenied { .. }) => StatusCode::FORBIDDEN,
                            Some(KernelError::InvalidConfig(_)) => StatusCode::BAD_REQUEST,
                            Some(KernelError::RateLimited(_)) => StatusCode::TOO_MANY_REQUESTS,
                            Some(KernelError::Unavailable(_)) => StatusCode::SERVICE_UNAVAILABLE,
                            _ => StatusCode::INTERNAL_SERVER_ERROR,
                        };
                        (
                            code,
                            axum::Json(serde_json::json!({"error": format!("{e:#}")})),
                        )
                            .into_response()
                    }
                }
            }
        };
        self.route(
            axum::Router::new().route(&format!("/rpc/{method}"), axum::routing::post(handler)),
        )
    }

    /// The time now, ms since the epoch, from the app's clock (`KernelConfig::clock`). Plugins read the time here
    /// rather than from the system, so the app (or a test) decides what "now" is.
    pub fn now_ms(&self) -> i64 {
        match self.kernel.upgrade() {
            Some(k) => (k.clock)(),
            None => crate::kernel::system_clock(),
        }
    }

    /// The plugin's audit trail.
    pub fn audit(&self) -> Audit {
        Audit::new(self.clone())
    }
}
