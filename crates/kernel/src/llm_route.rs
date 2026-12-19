//! Model providers as plugins, and the route from a plugin's request to one of them.
//!
//! - [`LlmProvider`] (service kind `llm`) speaks one wire protocol. The `llm.*` built-ins provide it
//!   (`llm:openai-compat`, `llm:anthropic`, `llm:gemini`).
//! - [`LlmPolicy`] is the app's choice of provider, connection, key and limits for each plugin's request (the
//!   owner's AI settings). Without a policy, [`LlmGateway`](crate::LlmGateway) uses the plain
//!   [`LlmBackend`](crate::LlmBackend).
//! - [`LlmHttp`] is the only way a provider reaches the network: the kernel sends to the connection's own
//!   address only (https, public addresses after DNS), attaches the key there, and the key never enters the
//!   provider or the feature plugin. A provider holding a key needs `secrets:llm`.
//!
//! Every request a feature plugin makes goes `llm:use` → hourly limit → `llm.request@1` waterfall → privacy
//! filter (last) → provider. Tool results the model reads pass the privacy filter too.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Method, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::egress::is_public_ip;
use crate::error::{KernelError, Result};
use crate::events::LlmMessage;
use crate::kernel::Kernel;
use crate::permissions::Permission;
use crate::services::Service;
use crate::transport::WireRequest;
use crate::vault::{SecretBytes, SecretRef};

/// Where the model key comes from. Opaque: nothing outside the kernel can read it back.
#[derive(Clone, Default)]
pub struct LlmKey(KeyInner);

#[derive(Clone, Default)]
enum KeyInner {
    #[default]
    None,
    Ref(SecretRef),
    Inline(Arc<SecretBytes>),
}

impl LlmKey {
    /// No key (some gateways need none).
    pub fn none() -> LlmKey {
        LlmKey(KeyInner::None)
    }
    /// A stored key, loaded by the kernel's secret backend when a request is sent.
    pub fn stored(r: SecretRef) -> LlmKey {
        LlmKey(KeyInner::Ref(r))
    }
    /// A key typed into a form and not saved (a connection test). Only the app builds connections.
    pub fn inline(key: &str) -> LlmKey {
        LlmKey(KeyInner::Inline(Arc::new(SecretBytes::new(
            key.trim().as_bytes().to_vec(),
        ))))
    }
    pub fn is_set(&self) -> bool {
        !matches!(self.0, KeyInner::None)
    }
}

impl std::fmt::Debug for LlmKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.is_set() {
            "LlmKey(set)"
        } else {
            "LlmKey(none)"
        })
    }
}

/// One model service as the owner configured it.
#[derive(Debug, Clone)]
pub struct LlmConnection {
    /// `openai`, `anthropic` or `gemini`.
    pub protocol: String,
    pub base_url: String,
    pub model: String,
    /// Output cap; 0 = the service's default.
    pub max_tokens: u32,
    /// Per model request.
    pub timeout: Duration,
    pub key: LlmKey,
}

/// Where the kernel puts the key in a provider's request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmKeyAt {
    /// `Authorization: Bearer <key>`.
    Bearer,
    /// The key as this header's value.
    Header(String),
}

/// A provider's HTTP request, without the key.
#[derive(Debug, Clone)]
pub struct LlmHttpRequest {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// Where the key goes, if the connection has one.
    pub key_at: Option<LlmKeyAt>,
}

#[derive(Debug, Clone)]
pub struct LlmHttpResponse {
    pub status: u16,
    pub body: Bytes,
}

/// A response whose body arrives in pieces (a streamed answer). Dropping `body` closes the request.
pub struct LlmHttpStream {
    pub status: u16,
    pub body: futures_util::stream::BoxStream<'static, Result<Bytes>>,
}

/// The network as a provider sees it: only the connection's own address.
#[async_trait]
pub trait LlmHttp: Send + Sync {
    async fn send(&self, req: LlmHttpRequest) -> Result<LlmHttpResponse>;
    /// The same request, the body handed over as it arrives. By default it comes as one piece.
    async fn send_stream(&self, req: LlmHttpRequest) -> Result<LlmHttpStream> {
        let r = self.send(req).await?;
        Ok(LlmHttpStream {
            status: r.status,
            body: Box::pin(futures_util::stream::once(async move { Ok(r.body) })),
        })
    }
}

/// A tool the model may call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmToolDef {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments.
    pub schema: Value,
}

/// Runs the tools the model calls. An `Err` goes back to the model as a failed result.
#[async_trait]
pub trait LlmTools: Send + Sync {
    async fn run(&self, name: &str, args: &Value) -> std::result::Result<String, String>;
    /// Checked before every model request: true stops the run (the page that asked was closed).
    fn stopped(&self) -> bool {
        false
    }
    /// Whether the answer's text should be streamed to [`text`](Self::text) as the model writes it.
    fn wants_text(&self) -> bool {
        false
    }
    /// More of the answer's visible text, as it arrives (only when [`wants_text`](Self::wants_text)). The
    /// pieces add up to the start of the final answer's text.
    fn text(&self, _delta: &str) {}
    /// Resolves when the run should stop at once (the page that asked was closed): the provider drops the
    /// open model request, which closes it.
    async fn cancelled(&self) {
        std::future::pending::<()>().await
    }
}

/// No tools.
pub struct NoLlmTools;

#[async_trait]
impl LlmTools for NoLlmTools {
    async fn run(&self, name: &str, _: &Value) -> std::result::Result<String, String> {
        Err(format!("unknown tool {name}"))
    }
}

/// Tokens of one or more model requests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmUsage {
    pub input: u64,
    pub output: u64,
}

/// Checked before every model request and told after it (the daily limit and usage accounting).
pub trait LlmMeter: Send + Sync {
    /// `Err` stops the run before the next request.
    fn gate(&self) -> std::result::Result<(), String>;
    fn record(&self, usage: LlmUsage);
}

/// One chat: a system prompt (a `system` message first), earlier turns, tools.
#[derive(Debug, Clone, Default)]
pub struct LlmChat {
    pub messages: Vec<LlmMessage>,
    pub tools: Vec<LlmToolDef>,
    /// Most model requests, tool rounds included.
    pub max_steps: u32,
}

impl LlmChat {
    /// A system prompt and one question, no tools.
    pub fn single(system: impl Into<String>, prompt: impl Into<String>) -> LlmChat {
        LlmChat {
            messages: vec![LlmMessage::system(system), LlmMessage::user(prompt)],
            tools: Vec::new(),
            max_steps: 1,
        }
    }
}

/// A model's answer to a chat.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LlmAnswer {
    pub text: String,
    /// The tools the model used, in order.
    pub tools_used: Vec<String>,
    pub usage: LlmUsage,
    /// Model requests made.
    pub requests: u32,
    /// Cut short by the output cap or the step limit.
    pub truncated: bool,
}

/// Why a chat failed, as the provider saw it. Carried inside the `anyhow::Error` the gateway returns.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LlmFailure {
    #[error("the model service answered {status}: {message}")]
    Http { status: u16, message: String },
    #[error("cannot reach the model service: {0}")]
    Network(String),
    #[error("unexpected answer from the model service: {0}")]
    Format(String),
    #[error("the model declined to answer")]
    Refused,
    /// Stopped before a request (daily limit, closed page).
    #[error("{0}")]
    Stopped(String),
    /// The feature cannot run now (AI off, the feature off, no key); nothing was sent.
    #[error("{0}")]
    NotReady(String),
}

impl LlmFailure {
    pub fn of(e: &anyhow::Error) -> Option<&LlmFailure> {
        e.downcast_ref::<LlmFailure>()
    }
}

/// A model provider for one wire protocol (service kind `llm`).
#[async_trait]
pub trait LlmProvider: Send + Sync + 'static {
    /// The protocol it speaks: `openai`, `anthropic` or `gemini`.
    fn protocol(&self) -> &str;
    /// Runs a chat, calling tools until the model answers or `max_steps` requests were made. Errors should be
    /// [`LlmFailure`]s.
    async fn chat(
        &self,
        conn: &LlmConnection,
        chat: &LlmChat,
        tools: &dyn LlmTools,
        meter: &dyn LlmMeter,
        http: &dyn LlmHttp,
    ) -> Result<LlmAnswer>;
    /// Model ids the service offers, sorted.
    async fn models(&self, conn: &LlmConnection, http: &dyn LlmHttp) -> Result<Vec<String>>;
}

impl Service for dyn LlmProvider {
    const NAME: &'static str = "llm";
}

/// Which provider and connection serve a plugin's request.
#[derive(Debug, Clone)]
pub struct LlmRoute {
    /// The `llm` service name, e.g. `openai-compat`.
    pub provider: String,
    pub conn: LlmConnection,
    /// Requests left today; `None` = no limit.
    pub daily_left: Option<u32>,
}

/// A feature plugin's switch and settings, as the owner set them in the AI settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LlmFeature {
    /// AI on, and this feature on.
    pub on: bool,
    /// AI on (the master switch).
    pub ai_on: bool,
    /// The model it would use.
    pub model: String,
    /// The feature's own settings (e.g. `weekly_day`).
    #[serde(default)]
    pub settings: Value,
}

/// The owner's AI settings, applied to every plugin request. Implemented by the app.
#[async_trait]
pub trait LlmPolicy: Send + Sync + 'static {
    /// The route for `plugin`, or why it cannot run now (AI off, its feature off, no key …).
    async fn route(&self, plugin: &str) -> std::result::Result<LlmRoute, String>;
    /// Requests made for `plugin` (usage accounting).
    async fn record(&self, plugin: &str, model: &str, usage: &[LlmUsage]);
    /// `plugin`'s feature switch and settings.
    async fn feature(&self, plugin: &str) -> LlmFeature;
    /// Turns `plugin`'s feature on or off and merges `settings` (only keys the feature owns are kept).
    async fn set_feature(&self, plugin: &str, on: bool, settings: Value) -> Result<LlmFeature>;
}

/// The provider name for a protocol: `openai` → `openai-compat`, others unchanged.
pub fn provider_for(protocol: &str) -> &str {
    match protocol {
        "openai" => "openai-compat",
        p => p,
    }
}

/// Counts requests against the day's limit and collects their usage.
pub(crate) struct Meter {
    left: Option<AtomicU32>,
    used: Mutex<Vec<LlmUsage>>,
}

impl Meter {
    pub(crate) fn new(left: Option<u32>) -> Meter {
        Meter {
            left: left.map(AtomicU32::new),
            used: Mutex::new(Vec::new()),
        }
    }
    pub(crate) fn take(&self) -> Vec<LlmUsage> {
        std::mem::take(&mut *self.used.lock().unwrap_or_else(|p| p.into_inner()))
    }
}

impl LlmMeter for Meter {
    fn gate(&self) -> std::result::Result<(), String> {
        let Some(left) = &self.left else {
            return Ok(());
        };
        left.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .map(|_| ())
            .map_err(|_| "the daily AI request limit is reached (change it in AI settings)".into())
    }
    fn record(&self, usage: LlmUsage) {
        self.used
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(usage);
    }
}

const FORBIDDEN_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "upgrade",
    "proxy-authorization",
    "authorization",
    "te",
    "trailer",
];

/// `https://host[:port]` of a model service URL, if it is an https URL with a host and no credentials.
pub fn llm_origin(url: &str) -> Option<String> {
    let u = Url::parse(url.trim()).ok()?;
    if u.scheme() != "https" || u.host_str().is_none() {
        return None;
    }
    if !u.username().is_empty() || u.password().is_some() {
        return None;
    }
    Some(u.origin().ascii_serialization())
}

/// The kernel's sender for one provider and connection.
pub(crate) struct KernelLlmHttp {
    pub(crate) kernel: Arc<Kernel>,
    /// The provider plugin, for its `secrets:llm` grant; `None` for providers the app registered.
    pub(crate) provider_plugin: Option<String>,
    pub(crate) origin: String,
    pub(crate) key: LlmKey,
    pub(crate) timeout: Duration,
}

impl KernelLlmHttp {
    pub(crate) fn new(
        kernel: Arc<Kernel>,
        provider_plugin: Option<String>,
        conn: &LlmConnection,
    ) -> Result<KernelLlmHttp> {
        let origin = llm_origin(&conn.base_url).ok_or_else(|| {
            LlmFailure::NotReady(
                "base_url must be an https:// address of a model service on the internet".into(),
            )
        })?;
        Ok(KernelLlmHttp {
            kernel,
            provider_plugin,
            origin,
            key: conn.key.clone(),
            timeout: conn.timeout,
        })
    }

    async fn key_bytes(&self) -> Result<Option<SecretBytes>> {
        match &self.key.0 {
            KeyInner::None => Ok(None),
            KeyInner::Inline(b) => Ok(Some(SecretBytes::new(b.expose().to_vec()))),
            KeyInner::Ref(r) => {
                if let Some(p) = &self.provider_plugin {
                    let m = self
                        .kernel
                        .manifest(p)
                        .ok_or_else(|| KernelError::UnknownPlugin(p.clone()))?;
                    if !m.grants.has(&Permission::SecretsLlm) {
                        self.kernel.audit.record(p, "secrets:llm", false);
                        return Err(KernelError::PermissionDenied {
                            plugin: p.clone(),
                            permission: "secrets:llm".into(),
                        }
                        .into());
                    }
                    self.kernel.audit.record(p, "secrets:llm", true);
                }
                Ok(Some(self.kernel.secrets.load(r).await?))
            }
        }
    }
}

fn refused(why: impl Into<String>) -> anyhow::Error {
    LlmFailure::Network(why.into()).into()
}

/// Takes a key out of a body that arrives in pieces: `carry` holds the end of the last piece while it could be
/// the start of the key.
pub(crate) fn redact_piece(carry: &mut Vec<u8>, piece: &[u8], key: &[u8]) -> Vec<u8> {
    let mut buf = std::mem::take(carry);
    buf.extend_from_slice(piece);
    let mut out = Vec::with_capacity(buf.len());
    let mut i = 0;
    while i < buf.len() {
        if buf[i..].starts_with(key) {
            out.extend_from_slice(b"[key]");
            i += key.len();
        } else if key.starts_with(&buf[i..]) {
            // The rest may be the start of the key: wait for the next piece.
            carry.extend_from_slice(&buf[i..]);
            break;
        } else {
            out.push(buf[i]);
            i += 1;
        }
    }
    out
}

fn net_failure(e: &anyhow::Error) -> anyhow::Error {
    let m = e.to_string();
    refused(if m.contains("timed out") || m.contains("timeout") {
        "timed out".to_string()
    } else if m.contains("response over") {
        m
    } else {
        "connection failed".to_string()
    })
}

impl KernelLlmHttp {
    /// The checked request on the wire, and the key text placed in it (to take out of the answer).
    async fn wire(&self, req: LlmHttpRequest) -> Result<(WireRequest, Option<String>)> {
        let url = Url::parse(&req.url).map_err(|_| refused("bad URL"))?;
        if url.scheme() != "https"
            || url.origin().ascii_serialization() != self.origin
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(refused(
                "requests may only go to the configured model service",
            ));
        }
        let port = url.port_or_known_default().unwrap_or(443);
        let (host, addrs) = match url.host() {
            Some(url::Host::Domain(d)) => {
                let host = d.trim_end_matches('.').to_ascii_lowercase();
                let addrs = tokio::time::timeout(
                    self.kernel.limits.egress_timeout,
                    self.kernel.resolver.resolve(&host, port),
                )
                .await
                .map_err(|_| refused(format!("{host}: DNS timed out")))?
                .map_err(|_| refused(format!("{host} does not resolve")))?;
                (host, addrs)
            }
            Some(url::Host::Ipv4(ip)) => (ip.to_string(), vec![(ip, port).into()]),
            Some(url::Host::Ipv6(ip)) => (ip.to_string(), vec![(ip, port).into()]),
            None => return Err(refused("no host")),
        };
        if addrs.is_empty() {
            return Err(refused(format!("{host} does not resolve")));
        }
        if addrs.iter().any(|a| !is_public_ip(a.ip())) {
            tracing::warn!(%host, "model request to a non-public address refused");
            return Err(refused(format!(
                "{host} is not a public address: local models are not supported"
            )));
        }
        let mut headers = HeaderMap::new();
        for (name, value) in &req.headers {
            let lname = name.to_ascii_lowercase();
            if FORBIDDEN_HEADERS.contains(&lname.as_str()) {
                return Err(refused(format!("header {name} may not be set")));
            }
            let n = HeaderName::from_bytes(lname.as_bytes()).map_err(|_| refused("bad header"))?;
            let v = HeaderValue::from_str(value).map_err(|_| refused("bad header value"))?;
            headers.append(n, v);
        }
        if req.body.is_some() && !headers.contains_key(reqwest::header::CONTENT_TYPE) {
            headers.insert(
                reqwest::header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
        }
        let mut key_text = None;
        if let (Some(at), Some(key)) = (&req.key_at, self.key_bytes().await?) {
            let text = std::str::from_utf8(key.expose())
                .map_err(|_| KernelError::Unavailable("the saved key is not text".into()))?
                .to_string();
            let (name, value) = match at {
                LlmKeyAt::Bearer => (reqwest::header::AUTHORIZATION, format!("Bearer {text}")),
                LlmKeyAt::Header(h) => (
                    HeaderName::from_bytes(h.to_ascii_lowercase().as_bytes())
                        .map_err(|_| refused("bad header"))?,
                    text.clone(),
                ),
            };
            if !text.is_empty() {
                let mut v = HeaderValue::from_str(&value)
                    .map_err(|_| KernelError::Unavailable("bad saved key".into()))?;
                v.set_sensitive(true);
                headers.insert(name, v);
                key_text = Some(text);
            }
        }
        let wire = WireRequest {
            method: req.method,
            url,
            host,
            addrs,
            headers,
            body: req.body.map(zeroize::Zeroizing::new),
            timeout: self.timeout,
            max_response: self.kernel.limits.egress_max_response,
        };
        Ok((wire, key_text))
    }
}

#[async_trait]
impl LlmHttp for KernelLlmHttp {
    async fn send(&self, req: LlmHttpRequest) -> Result<LlmHttpResponse> {
        let (wire, key_text) = self.wire(req).await?;
        let resp = self
            .kernel
            .transport
            .send(wire)
            .await
            .map_err(|e| net_failure(&e))?;
        // Whatever the service echoes, the key does not go back to the plugin.
        let body = match key_text {
            Some(k) if k.len() >= 4 => {
                let text = String::from_utf8_lossy(&resp.body);
                if text.contains(&k) {
                    Bytes::from(text.replace(&k, "[key]"))
                } else {
                    resp.body
                }
            }
            _ => resp.body,
        };
        Ok(LlmHttpResponse {
            status: resp.status,
            body,
        })
    }

    async fn send_stream(&self, req: LlmHttpRequest) -> Result<LlmHttpStream> {
        use futures_util::StreamExt;
        let (wire, key_text) = self.wire(req).await?;
        let resp = self
            .kernel
            .transport
            .send_stream(wire)
            .await
            .map_err(|e| net_failure(&e))?;
        // Whatever the service echoes, the key does not go back to the plugin, even split across pieces.
        let key = key_text.filter(|k| k.len() >= 4).map(String::into_bytes);
        let body = futures_util::stream::unfold(
            (resp.body, Vec::<u8>::new(), false),
            move |(mut body, mut carry, done)| {
                let key = key.clone();
                async move {
                    if done {
                        return None;
                    }
                    match body.next().await {
                        Some(Ok(piece)) => {
                            let out = match &key {
                                Some(k) => Bytes::from(redact_piece(&mut carry, &piece, k)),
                                None => piece,
                            };
                            Some((Ok(out), (body, carry, false)))
                        }
                        Some(Err(e)) => Some((Err(net_failure(&e)), (body, carry, true))),
                        None if carry.is_empty() => None,
                        None => {
                            let rest = Bytes::from(std::mem::take(&mut carry));
                            Some((Ok(rest), (body, carry, true)))
                        }
                    }
                }
            },
        );
        Ok(LlmHttpStream {
            status: resp.status,
            body: Box::pin(body),
        })
    }
}

/// Labels and secrets out of what the model reads back from tools.
pub(crate) struct FilteredTools<'a> {
    pub(crate) inner: &'a dyn LlmTools,
    pub(crate) labels: Vec<String>,
}

#[async_trait]
impl LlmTools for FilteredTools<'_> {
    async fn run(&self, name: &str, args: &Value) -> std::result::Result<String, String> {
        let clean = |s: String| -> String {
            let s = crate::llm::strip_labels(&s, &self.labels);
            match crate::llm::scan_secrets(&s) {
                Some(kind) => format!("(withheld: the result contained a {kind})"),
                None => s,
            }
        };
        match self.inner.run(name, args).await {
            Ok(s) => Ok(clean(s)),
            Err(e) => Err(clean(e)),
        }
    }
    fn stopped(&self) -> bool {
        self.inner.stopped()
    }
    // The model's own output goes on as it is, as the final answer does: the model only ever read masked
    // labels and filtered tool results, and the key is taken out of every response body by the sender.
    fn wants_text(&self) -> bool {
        self.inner.wants_text()
    }
    fn text(&self, delta: &str) {
        self.inner.text(delta)
    }
    async fn cancelled(&self) {
        self.inner.cancelled().await
    }
}

impl Kernel {
    /// The provider service `name` and the plugin that provides it (`None` when the app does).
    pub(crate) fn llm_provider(
        &self,
        name: &str,
    ) -> Option<(Arc<dyn LlmProvider>, Option<String>)> {
        let p = self.services.get_named::<dyn LlmProvider>(name)?;
        Some((p, self.services.provider_of::<dyn LlmProvider>(name)))
    }

    fn provider_or_off(&self, name: &str) -> Result<(Arc<dyn LlmProvider>, Option<String>)> {
        self.llm_provider(name).ok_or_else(|| {
            LlmFailure::NotReady(format!(
                "the model provider plugin llm.{name} is off: turn it on in Plugins"
            ))
            .into()
        })
    }

    /// For the app's AI settings: one short chat with a connection the owner typed (not saved). Not
    /// filtered: the prompt is the app's own.
    pub async fn llm_probe(
        self: &Arc<Self>,
        provider: &str,
        conn: &LlmConnection,
        system: &str,
        prompt: &str,
    ) -> Result<LlmAnswer> {
        let (p, plugin) = self.provider_or_off(provider)?;
        let http = KernelLlmHttp::new(self.clone(), plugin, conn)?;
        let meter = Meter::new(None);
        p.chat(
            conn,
            &LlmChat::single(system, prompt),
            &NoLlmTools,
            &meter,
            &http,
        )
        .await
    }

    /// For the app's AI settings: the models a connection offers.
    pub async fn llm_models(
        self: &Arc<Self>,
        provider: &str,
        conn: &LlmConnection,
    ) -> Result<Vec<String>> {
        let (p, plugin) = self.provider_or_off(provider)?;
        let http = KernelLlmHttp::new(self.clone(), plugin, conn)?;
        p.models(conn, &http).await
    }

    /// Whether a provider for `protocol` is running.
    pub fn llm_provider_on(&self, protocol: &str) -> bool {
        self.llm_provider(provider_for(protocol)).is_some()
    }
}

#[cfg(test)]
mod stream_tests {
    use super::redact_piece;

    /// Feeds `pieces` through the redactor, then flushes what is held back.
    fn run(pieces: &[&str], key: &str) -> (Vec<String>, String) {
        let mut carry = Vec::new();
        let mut out = Vec::new();
        for p in pieces {
            out.push(
                String::from_utf8(redact_piece(&mut carry, p.as_bytes(), key.as_bytes())).unwrap(),
            );
        }
        let all = out.concat() + &String::from_utf8(carry).unwrap();
        (out, all)
    }

    #[test]
    fn a_key_split_across_pieces_never_gets_out() {
        let key = "sk-SECRET-123";
        for cut in 1..key.len() {
            let a = format!("data: your key {}", &key[..cut]);
            let b = format!("{} ok\n\n", &key[cut..]);
            let (out, all) = run(&[&a, &b], key);
            assert_eq!(all, "data: your key [key] ok\n\n", "cut at {cut}");
            if cut >= 3 {
                assert!(!out[0].contains(&key[..cut]), "held back: {out:?}");
            }
        }
        let (_, all) = run(&["sk-SECRET-123sk-SECRET-123", "x"], key);
        assert_eq!(all, "[key][key]x");
    }

    #[test]
    fn text_that_only_looks_like_the_start_of_a_key_is_let_through() {
        let (out, all) = run(&["data: sk-", "nope\n\n"], "sk-SECRET-123");
        assert_eq!(out[0], "data: ", "the possible start is held back");
        assert_eq!(all, "data: sk-nope\n\n");
        // A piece that ends mid-event is not held back when it cannot be the key.
        let (out, _) = run(&["data: {\"text\":\"hi\"}\n\n"], "sk-SECRET-123");
        assert_eq!(out[0], "data: {\"text\":\"hi\"}\n\n");
    }
}
