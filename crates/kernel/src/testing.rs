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
    use rand::TryRng;
    rand::rngs::SysRng.try_next_u64().expect("os rng")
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

/// One request as it reached the fake transport: after every kernel check, with attached secrets in place.
#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    pub method: String,
    pub url: String,
    pub host: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Sent {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

/// How the fake answers one host.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub body: String,
    pub delay: Option<Duration>,
    /// Fail as a network error with this text instead of answering.
    pub error: Option<String>,
    /// A streamed body (when the request is sent as a stream): these pieces, each after its wait, instead of
    /// `body`. A plain request gets them joined.
    pub chunks: Option<Vec<(Duration, String)>>,
}

impl Default for Reply {
    fn default() -> Self {
        Reply {
            status: 200,
            body: r#"{"ok":true}"#.into(),
            delay: None,
            error: None,
            chunks: None,
        }
    }
}

/// The egress transport in tests: records what would go on the wire and answers per host (200 `{"ok":true}`
/// unless told otherwise). Everything before it (manifest hosts, DNS through [`FakeResolver`], public-IP checks,
/// secret placement) is the real kernel code.
#[derive(Default)]
pub struct FakeTransport {
    sent: Mutex<Vec<Sent>>,
    replies: Mutex<HashMap<String, Reply>>,
    /// Answers used once each, in order, before `replies`.
    queued: Mutex<HashMap<String, std::collections::VecDeque<Reply>>>,
    /// Streamed bodies dropped before their last piece (the reader stopped).
    closed_early: Arc<AtomicU64>,
    /// Streamed pieces handed over.
    pieces: Arc<AtomicU64>,
}

impl FakeTransport {
    pub fn reply(&self, host: &str, r: Reply) {
        lock(&self.replies).insert(host.to_string(), r);
    }
    /// Answers for the next requests to `host`, one each in order; then [`reply`](Self::reply)'s answer.
    pub fn queue(&self, host: &str, replies: Vec<Reply>) {
        lock(&self.queued)
            .entry(host.to_string())
            .or_default()
            .extend(replies);
    }
    pub fn sent(&self) -> Vec<Sent> {
        lock(&self.sent).clone()
    }
    pub fn sent_to(&self, host: &str) -> Vec<Sent> {
        self.sent().into_iter().filter(|s| s.host == host).collect()
    }
    pub fn clear(&self) {
        lock(&self.sent).clear();
    }
    /// How many streamed bodies were dropped before their last piece.
    pub fn closed_early(&self) -> u64 {
        self.closed_early.load(Ordering::SeqCst)
    }
    /// How many streamed pieces were handed over.
    pub fn pieces_sent(&self) -> u64 {
        self.pieces.load(Ordering::SeqCst)
    }

    fn take(&self, req: &crate::transport::WireRequest) -> Reply {
        let queued = lock(&self.queued)
            .get_mut(&req.host)
            .and_then(|q| q.pop_front());
        let reply = queued.unwrap_or_else(|| {
            lock(&self.replies)
                .get(&req.host)
                .cloned()
                .unwrap_or_default()
        });
        lock(&self.sent).push(Sent {
            method: req.method.to_string(),
            url: req.url.to_string(),
            host: req.host.clone(),
            headers: req
                .headers
                .iter()
                .map(|(n, v)| {
                    (
                        n.to_string(),
                        String::from_utf8_lossy(v.as_bytes()).into_owned(),
                    )
                })
                .collect(),
            body: req.body.as_deref().cloned().unwrap_or_default(),
        });
        reply
    }
}

/// Counts a streamed body dropped before its end.
struct Unfinished(Arc<AtomicU64>, bool);

impl Unfinished {
    fn finish(&mut self) {
        self.1 = true;
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        if !self.1 {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[async_trait]
impl crate::transport::EgressTransport for FakeTransport {
    async fn send(
        &self,
        req: crate::transport::WireRequest,
    ) -> Result<crate::egress::EgressResponse> {
        let mut reply = self.take(&req);
        if let Some(c) = reply.chunks.take() {
            reply.body = c.into_iter().map(|(_, s)| s).collect();
        }
        if let Some(d) = reply.delay {
            tokio::time::sleep(d).await;
        }
        if let Some(e) = reply.error {
            anyhow::bail!("{e}");
        }
        Ok(crate::egress::EgressResponse {
            status: reply.status,
            headers: vec![("content-type".into(), "application/json".into())],
            body: bytes::Bytes::from(reply.body.into_bytes()),
        })
    }

    async fn send_stream(
        &self,
        req: crate::transport::WireRequest,
    ) -> Result<crate::transport::EgressStream> {
        let reply = self.take(&req);
        if let Some(d) = reply.delay {
            tokio::time::sleep(d).await;
        }
        if let Some(e) = reply.error {
            anyhow::bail!("{e}");
        }
        let chunks = reply
            .chunks
            .unwrap_or_else(|| vec![(Duration::ZERO, reply.body)]);
        let guard = Unfinished(self.closed_early.clone(), false);
        let pieces = self.pieces.clone();
        let body = futures_util::stream::unfold(
            (chunks.into_iter(), guard),
            move |(mut it, mut guard)| {
                let pieces = pieces.clone();
                async move {
                    let Some((wait, piece)) = it.next() else {
                        guard.finish();
                        return None;
                    };
                    if !wait.is_zero() {
                        tokio::time::sleep(wait).await;
                    }
                    pieces.fetch_add(1, Ordering::SeqCst);
                    Some((Ok(bytes::Bytes::from(piece.into_bytes())), (it, guard)))
                }
            },
        );
        Ok(crate::transport::EgressStream {
            status: reply.status,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            body: Box::pin(body),
        })
    }
}

/// A WebSocket connection the fake transport opened.
#[derive(Debug, Clone)]
pub struct WsOpened {
    pub url: String,
    pub host: String,
    pub addrs: Vec<SocketAddr>,
}

type WsScript = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

/// The WebSocket transport in tests: records connections and frames sent (with attached secrets in place, as
/// they would go on the wire). Each frame sent is answered by the script for its host (default: nothing);
/// after the queued frames, `recv` ends the connection.
#[derive(Default)]
pub struct FakeWs {
    opened: Mutex<Vec<WsOpened>>,
    frames: Arc<Mutex<Vec<(String, String)>>>,
    scripts: Mutex<HashMap<String, WsScript>>,
}

impl FakeWs {
    /// Answers each text frame sent to `host` with the frames `f` returns.
    pub fn script(&self, host: &str, f: impl Fn(&str) -> Vec<String> + Send + Sync + 'static) {
        lock(&self.scripts).insert(host.to_string(), Arc::new(f));
    }
    pub fn opened(&self) -> Vec<WsOpened> {
        lock(&self.opened).clone()
    }
    /// `(host, text)` of every text frame sent.
    pub fn frames(&self) -> Vec<(String, String)> {
        lock(&self.frames).clone()
    }
}

struct FakeWire {
    host: String,
    frames: Arc<Mutex<Vec<(String, String)>>>,
    script: Option<WsScript>,
    queue: std::collections::VecDeque<String>,
}

#[async_trait]
impl crate::ws::WsWire for FakeWire {
    async fn send(&mut self, m: crate::ws::WsMessage) -> Result<()> {
        if let crate::ws::WsMessage::Text(t) = m {
            if let Some(s) = &self.script {
                self.queue.extend(s(&t));
            }
            lock(&self.frames).push((self.host.clone(), t));
        }
        Ok(())
    }
    async fn recv(&mut self) -> Option<Result<crate::ws::WsMessage>> {
        self.queue
            .pop_front()
            .map(|t| Ok(crate::ws::WsMessage::Text(t)))
    }
}

#[async_trait]
impl crate::ws::WsTransport for FakeWs {
    async fn connect(&self, t: crate::ws::WsTarget) -> Result<Box<dyn crate::ws::WsWire>> {
        lock(&self.opened).push(WsOpened {
            url: t.url.to_string(),
            host: t.host.clone(),
            addrs: t.addrs.clone(),
        });
        Ok(Box::new(FakeWire {
            script: lock(&self.scripts).get(&t.host).cloned(),
            host: t.host,
            frames: self.frames.clone(),
            queue: Default::default(),
        }))
    }
}

/// One message as it reached the fake SMTP transport.
#[derive(Debug, Clone, PartialEq)]
pub struct SmtpSent {
    pub host: String,
    pub port: u16,
    pub implicit_tls: bool,
    pub username: String,
    /// The attached password, for tests that check the kernel attached the right one.
    pub password: String,
    pub envelope_from: Option<String>,
    pub envelope_to: Vec<String>,
    /// The formatted message.
    pub message: Vec<u8>,
}

/// The SMTP transport in tests.
#[derive(Default)]
pub struct FakeSmtp {
    sent: Mutex<Vec<SmtpSent>>,
    /// Fail every submission with this text.
    pub fail: Mutex<Option<String>>,
}

impl FakeSmtp {
    pub fn sent(&self) -> Vec<SmtpSent> {
        lock(&self.sent).clone()
    }
}

#[async_trait]
impl crate::transport::SmtpTransport for FakeSmtp {
    async fn send(&self, w: crate::transport::SmtpWire) -> Result<()> {
        if let Some(e) = lock(&self.fail).clone() {
            anyhow::bail!("{e}");
        }
        let env = w.message.envelope();
        lock(&self.sent).push(SmtpSent {
            host: w.host.clone(),
            port: w.port,
            implicit_tls: w.implicit_tls,
            username: w.username.clone(),
            password: String::from_utf8_lossy(w.password.expose()).into_owned(),
            envelope_from: env.from().map(|a| a.to_string()),
            envelope_to: env.to().iter().map(|a| a.to_string()).collect(),
            message: w.message.formatted(),
        });
        Ok(())
    }
}

/// A stand-in for the app's AES-GCM sealer: bound to the context, and no plaintext in the stored text.
pub struct FakeSealer;

impl FakeSealer {
    fn pad(context: &str, n: usize) -> Vec<u8> {
        use sha2::Digest;
        let mut out = Vec::with_capacity(n);
        let mut i = 0u32;
        while out.len() < n {
            let mut h = sha2::Sha256::new();
            h.update(context.as_bytes());
            h.update(i.to_le_bytes());
            out.extend_from_slice(&h.finalize());
            i += 1;
        }
        out.truncate(n);
        out
    }
}

impl crate::adopt::SealOps for FakeSealer {
    fn open(&self, context: &str, sealed: &str) -> anyhow::Result<Vec<u8>> {
        let raw = hex::decode(
            sealed
                .strip_prefix("t1.")
                .ok_or_else(|| anyhow::anyhow!("not sealed"))?,
        )?;
        let (tag, ct) = raw.split_at(raw.len().min(8));
        let pad = Self::pad(context, ct.len() + 8);
        anyhow::ensure!(tag == &pad[ct.len()..], "wrong context");
        Ok(ct.iter().zip(&pad).map(|(a, b)| a ^ b).collect())
    }
    fn seal(&self, context: &str, plain: &[u8]) -> anyhow::Result<String> {
        let pad = Self::pad(context, plain.len() + 8);
        let mut out = pad[plain.len()..].to_vec();
        out.extend(plain.iter().zip(&pad).map(|(a, b)| a ^ b));
        Ok(format!("t1.{}", hex::encode(out)))
    }
}

/// Builds a [`TestKernel`].
pub struct TestKernelBuilder {
    plugins: Vec<Box<dyn Plugin>>,
    sealer: Option<Arc<dyn crate::adopt::SealOps>>,
    limits: Limits,
    labels: Vec<String>,
    auth: Arc<dyn AuthCheck>,
    autostart: bool,
    memory: bool,
    trades: Option<Arc<dyn crate::stores::TradeStore>>,
    accounts: Option<Arc<dyn crate::stores::AccountStore>>,
    llm_policy: Option<Arc<dyn crate::llm_route::LlmPolicy>>,
    journal: Option<Arc<dyn crate::journal::JournalStore>>,
    trade_writer: Option<Arc<dyn crate::trade_write::TradeWriter>>,
    egress: Option<Arc<dyn crate::transport::EgressTransport>>,
    clock: Option<fn() -> i64>,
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
        sealer: None,
        trades: None,
        accounts: None,
        llm_policy: None,
        journal: None,
        trade_writer: None,
        egress: None,
        clock: None,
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
    /// Serve `adopted/…` secrets from sealed app rows, opened with `ops` (see [`crate::SealedRows`]); other
    /// refs still come from [`FakeSecrets`].
    pub fn sealed_rows(mut self, ops: Arc<dyn crate::adopt::SealOps>) -> Self {
        self.sealer = Some(ops);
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
    /// The owner's AI settings; with it, `ctx.llm()` goes to `llm` provider services.
    pub fn llm_policy(mut self, p: Arc<dyn crate::llm_route::LlmPolicy>) -> Self {
        self.llm_policy = Some(p);
        self
    }
    /// The app's journal store, read through `Ctx::journal`.
    pub fn journal(mut self, j: Arc<dyn crate::journal::JournalStore>) -> Self {
        self.journal = Some(j);
        self
    }
    /// The app's trade storage, write side (`Ctx::trade_writer`).
    pub fn trade_writer(mut self, w: Arc<dyn crate::trade_write::TradeWriter>) -> Self {
        self.trade_writer = Some(w);
        self
    }
    /// Another last hop for HTTPS egress (a recorded exchange, say) instead of [`FakeTransport`]; the kernel's
    /// checks still run before it.
    pub fn egress(mut self, t: Arc<dyn crate::transport::EgressTransport>) -> Self {
        self.egress = Some(t);
        self
    }
    /// The clock plugins read through `Ctx::now_ms` (default: the system clock).
    pub fn clock(mut self, c: fn() -> i64) -> Self {
        self.clock = Some(c);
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
        let transport = Arc::new(FakeTransport::default());
        let ws = Arc::new(FakeWs::default());
        let smtp = Arc::new(FakeSmtp::default());
        let backend: Arc<dyn SecretBackend> = match self.sealer {
            Some(ops) => Arc::new(crate::adopt::SealedRows::new(
                pool.clone(),
                ops,
                secrets.clone(),
            )),
            None => secrets.clone(),
        };
        let mut cfg = KernelConfig::new(pool);
        cfg.include_builtin = false;
        cfg.plugins = self.plugins;
        cfg.auth = self.auth;
        cfg.secrets = backend;
        cfg.transport = match self.egress {
            Some(t) => t,
            None => transport.clone(),
        };
        cfg.ws = ws.clone();
        cfg.trade_writer = self.trade_writer;
        cfg.smtp = smtp.clone();
        cfg.llm = Some(llm.clone());
        cfg.labels = labels.clone();
        cfg.resolver = resolver.clone();
        cfg.limits = self.limits;
        cfg.autostart = self.autostart;
        cfg.trades = self.trades;
        cfg.accounts = self.accounts;
        cfg.llm_policy = self.llm_policy;
        cfg.journal = self.journal;
        if let Some(c) = self.clock {
            cfg.clock = c;
        }
        let kernel = Kernel::start(cfg).await?;
        Ok(TestKernel {
            kernel,
            secrets,
            llm,
            resolver,
            labels,
            transport,
            ws,
            smtp,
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
    pub transport: Arc<FakeTransport>,
    pub ws: Arc<FakeWs>,
    pub smtp: Arc<FakeSmtp>,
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
