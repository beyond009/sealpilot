//! Test harness: a kernel on a throwaway SQLite database, fake backends, and helpers to emit events and look at
//! a plugin's effects.
//!
//! ```ignore
//! let tk = testing::test_kernel().plugin(my_plugin()).start().await?;
//! tk.enable("acme.x").await?;
//! tk.emit(events::DayClosed { day: "2026-12-19".into(), tz: "UTC".into() }).await?;
//! assert!(tk.effects("acme.x").contains(&"listen day.closed@1".to_string()));
//! ```

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::SqlitePool;

use crate::ctx::lock;
use crate::events::LlmRequest;
use crate::http::{AllowAll, AuthCheck};
use crate::kernel::{Kernel, KernelConfig, Limits, PluginState};
use crate::llm::{LabelSource, LlmBackend, LlmResponse};
use crate::manifest::Manifest;
use crate::services::{Notification, NotifyChannel};
use crate::vault::{SecretBackend, SecretBytes, SecretRef};
use crate::{BoxFuture, Ctx, KernelError, Plugin, Result};

static DB_SEQ: AtomicU64 = AtomicU64::new(0);

/// A pool on a fresh database file in the temp directory (journal in memory, busy timeout). Returns the pool and the path.
pub async fn temp_pool() -> Result<(SqlitePool, PathBuf)> {
    let n = DB_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "sealpilot-kernel-test-{}-{n}-{}.db",
        std::process::id(),
        rand_suffix()
    ));
    let opts = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Memory)
        .busy_timeout(Duration::from_secs(10));
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await?;
    Ok((pool, path))
}

/// An in-memory pool. sqlx opens `sqlite::memory:` in shared-cache mode, so the kernel's plugin pool sees the
/// same database. Shared cache uses table locks, so prefer [`temp_pool`] for concurrent tests.
pub async fn memory_pool() -> Result<SqlitePool> {
    Ok(SqlitePoolOptions::new()
        .max_connections(1)
        .min_connections(1)
        .connect("sqlite::memory:")
        .await?)
}

fn rand_suffix() -> u64 {
    use rand::RngCore;
    rand::rngs::OsRng.next_u64()
}

/// A plugin made from a manifest and a closure.
pub struct FnPlugin {
    manifest: &'static Manifest,
    f: ApplyFn,
}

type ApplyFn = Arc<dyn Fn(Ctx, Value) -> BoxFuture<'static, Result<()>> + Send + Sync>;

impl FnPlugin {
    /// Panics if the manifest is invalid (tests want to know at once). Returns the boxed plugin, ready for
    /// the kernel config.
    #[allow(clippy::new_ret_no_self)]
    pub fn new(
        manifest_toml: &str,
        f: impl Fn(Ctx, Value) -> BoxFuture<'static, Result<()>> + Send + Sync + 'static,
    ) -> Box<dyn Plugin> {
        let m = Manifest::parse(manifest_toml).unwrap_or_else(|e| panic!("test manifest: {e}"));
        Box::new(FnPlugin {
            manifest: m.leak(),
            f: Arc::new(f),
        })
    }
}

impl Plugin for FnPlugin {
    fn manifest(&self) -> &'static Manifest {
        self.manifest
    }
    fn apply<'a>(&'a self, ctx: Ctx, config: Value) -> BoxFuture<'a, Result<()>> {
        (self.f)(ctx, config)
    }
}

/// A minimal manifest for `id`, with more TOML appended (sections such as `[permissions]`).
pub fn manifest_toml(id: &str, extra: &str) -> String {
    format!("id = \"{id}\"\nname = \"{id}\"\nversion = \"0.1.0\"\napi = \"1\"\nkind = \"builtin\"\n{extra}\n")
}

/// Secrets held in memory.
#[derive(Default)]
pub struct FakeSecrets {
    map: Mutex<HashMap<String, Vec<u8>>>,
}

impl FakeSecrets {
    pub fn insert(&self, path: &str, secret: &[u8]) {
        lock(&self.map).insert(path.to_string(), secret.to_vec());
    }
}

#[async_trait]
impl SecretBackend for FakeSecrets {
    async fn load(&self, r: &SecretRef) -> Result<SecretBytes> {
        lock(&self.map)
            .get(r.path())
            .map(|b| SecretBytes::new(b.clone()))
            .ok_or_else(|| KernelError::Unavailable(format!("no secret {r}")).into())
    }

    /// A stand-in signature: SHA-256 of the typed data, padded to 65 bytes.
    async fn sign_eip712(&self, r: &SecretRef, typed_data: &Value) -> Result<Vec<u8>> {
        use sha2::Digest;
        self.load(r).await?;
        let mut sig = sha2::Sha256::digest(typed_data.to_string().as_bytes()).to_vec();
        sig.resize(65, 0);
        Ok(sig)
    }
}

/// A model that records requests and answers with a fixed text.
pub struct FakeLlm {
    pub requests: Mutex<Vec<LlmRequest>>,
    pub reply: Mutex<String>,
}

impl Default for FakeLlm {
    fn default() -> Self {
        FakeLlm {
            requests: Mutex::new(Vec::new()),
            reply: Mutex::new("ok".into()),
        }
    }
}

impl FakeLlm {
    pub fn requests(&self) -> Vec<LlmRequest> {
        lock(&self.requests).clone()
    }
}

#[async_trait]
impl LlmBackend for FakeLlm {
    async fn complete(&self, req: &LlmRequest) -> Result<LlmResponse> {
        lock(&self.requests).push(req.clone());
        Ok(LlmResponse {
            text: lock(&self.reply).clone(),
            model: Some("fake".into()),
            tool_calls: vec![],
            usage: None,
        })
    }
}

/// DNS answers set by the test. Unknown hosts do not resolve.
#[derive(Default)]
pub struct FakeResolver {
    map: Mutex<HashMap<String, Vec<IpAddr>>>,
}

impl FakeResolver {
    pub fn set(&self, host: &str, ips: &[&str]) {
        let ips = ips.iter().map(|s| s.parse().expect("ip")).collect();
        lock(&self.map).insert(host.to_string(), ips);
    }
}

#[async_trait]
impl crate::egress::Resolver for FakeResolver {
    async fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        lock(&self.map)
            .get(host)
            .map(|ips| ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect())
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "unknown host"))
    }
}

/// Account labels the test can change.
#[derive(Default)]
pub struct FakeLabels(pub Mutex<Vec<String>>);

impl FakeLabels {
    pub fn set(&self, labels: &[&str]) {
        *lock(&self.0) = labels.iter().map(|s| s.to_string()).collect();
    }
}

impl LabelSource for FakeLabels {
    fn labels(&self) -> Vec<String> {
        lock(&self.0).clone()
    }
}

/// A notification channel that records what it gets.
#[derive(Default)]
pub struct FakeNotify {
    pub sent: Mutex<Vec<Notification>>,
    pub fail: std::sync::atomic::AtomicBool,
}

impl FakeNotify {
    pub fn sent(&self) -> Vec<Notification> {
        lock(&self.sent).clone()
    }
}

#[async_trait]
impl NotifyChannel for FakeNotify {
    async fn send(&self, n: &Notification) -> Result<()> {
        if self.fail.load(Ordering::SeqCst) {
            anyhow::bail!("channel down");
        }
        lock(&self.sent).push(n.clone());
        Ok(())
    }
}

/// Builds a [`TestKernel`].
pub struct TestKernelBuilder {
    plugins: Vec<Box<dyn Plugin>>,
    limits: Limits,
    labels: Vec<String>,
    auth: Arc<dyn AuthCheck>,
    autostart: bool,
    memory: bool,
    trades: Option<Arc<dyn crate::stores::TradeStore>>,
    accounts: Option<Arc<dyn crate::stores::AccountStore>>,
}

/// Starts building a test kernel: no built-ins, everyone signed in, short timeouts, autostart on.
pub fn test_kernel() -> TestKernelBuilder {
    TestKernelBuilder {
        plugins: Vec::new(),
        limits: Limits {
            apply_timeout: Duration::from_secs(5),
            listener_timeout: Duration::from_secs(2),
            step_timeout: Duration::from_secs(1),
            ..Limits::default()
        },
        labels: Vec::new(),
        auth: Arc::new(AllowAll),
        autostart: true,
        memory: false,
        trades: None,
        accounts: None,
    }
}

impl TestKernelBuilder {
    pub fn plugin(mut self, p: Box<dyn Plugin>) -> Self {
        self.plugins.push(p);
        self
    }
    pub fn limits(mut self, f: impl FnOnce(&mut Limits)) -> Self {
        f(&mut self.limits);
        self
    }
    pub fn labels(mut self, labels: &[&str]) -> Self {
        self.labels = labels.iter().map(|s| s.to_string()).collect();
        self
    }
    pub fn auth(mut self, a: Arc<dyn AuthCheck>) -> Self {
        self.auth = a;
        self
    }
    pub fn autostart(mut self, on: bool) -> Self {
        self.autostart = on;
        self
    }
    /// The app's trade store, read by plugins through `Ctx::trades`.
    pub fn trades(mut self, t: Arc<dyn crate::stores::TradeStore>) -> Self {
        self.trades = Some(t);
        self
    }
    /// The app's account store, read by plugins through `Ctx::accounts`.
    pub fn accounts(mut self, a: Arc<dyn crate::stores::AccountStore>) -> Self {
        self.accounts = Some(a);
        self
    }
    /// Use an in-memory database instead of a temp file.
    pub fn in_memory(mut self) -> Self {
        self.memory = true;
        self
    }

    pub async fn start(self) -> Result<TestKernel> {
        let (pool, path) = if self.memory {
            (memory_pool().await?, None)
        } else {
            temp_pool().await.map(|(p, f)| (p, Some(f)))?
        };
        let secrets = Arc::new(FakeSecrets::default());
        let llm = Arc::new(FakeLlm::default());
        let resolver = Arc::new(FakeResolver::default());
        let labels = Arc::new(FakeLabels::default());
        labels.set(&self.labels.iter().map(String::as_str).collect::<Vec<_>>());
        let mut cfg = KernelConfig::new(pool);
        cfg.include_builtin = false;
        cfg.plugins = self.plugins;
        cfg.auth = self.auth;
        cfg.secrets = secrets.clone();
        cfg.llm = Some(llm.clone());
        cfg.labels = labels.clone();
        cfg.resolver = resolver.clone();
        cfg.limits = self.limits;
        cfg.autostart = self.autostart;
        cfg.trades = self.trades;
        cfg.accounts = self.accounts;
        let kernel = Kernel::start(cfg).await?;
        Ok(TestKernel {
            kernel,
            secrets,
            llm,
            resolver,
            labels,
            path,
        })
    }
}

/// A kernel with fake backends. Derefs to [`Kernel`].
pub struct TestKernel {
    pub kernel: Arc<Kernel>,
    pub secrets: Arc<FakeSecrets>,
    pub llm: Arc<FakeLlm>,
    pub resolver: Arc<FakeResolver>,
    pub labels: Arc<FakeLabels>,
    path: Option<PathBuf>,
}

impl Deref for TestKernel {
    type Target = Kernel;
    fn deref(&self) -> &Kernel {
        &self.kernel
    }
}

impl Drop for TestKernel {
    fn drop(&mut self) {
        if let Some(p) = &self.path {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", p.display()));
            }
        }
    }
}

/// Polls `cond` until it holds or `timeout` passes. Returns whether it held.
pub async fn eventually(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if cond() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

impl TestKernel {
    /// Runs pending reconciliation, then waits (up to 2 s) until plugins that are not running have no tasks
    /// left. Returns false if some task outlived the wait.
    pub async fn settle(&self) -> bool {
        self.kernel.settle().await;
        let k = self.kernel.clone();
        eventually(Duration::from_secs(2), || {
            k.status()
                .iter()
                .filter(|s| !matches!(s.state, PluginState::Active))
                .all(|s| s.live_tasks == 0)
        })
        .await
    }

    /// Runs `f` with the lifecycle lock held, after reconciling and after the tasks of plugins that are not
    /// running have gone (up to 2 s). Nothing can start or stop while `f` looks.
    pub async fn quiescent<R>(&self, f: impl FnOnce(&TestKernel) -> R) -> R {
        let _g = self.kernel.ops_lock().await;
        self.kernel.reconcile_held().await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            let busy = self
                .kernel
                .status()
                .iter()
                .any(|s| !matches!(s.state, PluginState::Active) && s.live_tasks > 0);
            if !busy {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        f(self)
    }

    /// Everything a plugin has registered that is still live: effects, routes, handlers and tasks.
    pub fn footprint(&self, id: &str) -> Footprint {
        let (api, hooks) = self.kernel.mounted(id);
        Footprint {
            effects: self.kernel.live_effects(id),
            tasks: self.kernel.live_tasks(id),
            routes: api + hooks,
            handlers: self.kernel.handlers(id),
            services: self
                .kernel
                .services()
                .iter()
                .filter(|s| s.provider.as_deref() == Some(id))
                .count(),
        }
    }
}

/// What a plugin holds; all zero when it is fully stopped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Footprint {
    pub effects: usize,
    pub tasks: usize,
    pub routes: usize,
    pub handlers: usize,
    pub services: usize,
}

impl Footprint {
    pub fn is_empty(&self) -> bool {
        *self == Footprint::default()
    }
}
