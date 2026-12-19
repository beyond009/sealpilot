//! Per-call store state and the host side of every `sealpilot:plugin` import.
//!
//! Each import does the same things in the same order:
//!
//! 1. count the call against the per-call host-call budget (trap when spent);
//! 2. check the plugin's grants; a missing grant records a
//!    [`HostError::PermissionDenied`] and traps;
//! 3. check sizes and per-kind budgets; these return an `error.limit` value;
//! 4. call [`HostApi`], and cap what comes back.

use std::sync::Arc;
use std::time::Instant;

use wasmtime::component::{Resource, ResourceTable};
use wasmtime::ResourceLimiter;

use crate::api::HostApi;
use crate::bindings::sealpilot::plugin::{
    clock, events, http, kv, llm, log, notify, trades, types, vault,
};
use crate::error::HostError;
use crate::grants::Grants;
use crate::limits::Limits;
use crate::{EventEnvelope, PluginError};

/// A vault handle as the host keeps it: only the reference, never the secret.
#[derive(Debug)]
pub struct SecretRef {
    reference: String,
}

/// Memory and table caps for one store.
#[derive(Debug)]
pub(crate) struct Limiter {
    memory_cap: usize,
    table_cap: usize,
    instances: usize,
    tables: usize,
    memories: usize,
    /// Bytes of linear memory granted so far, across all memories.
    memory_total: usize,
    pub(crate) memory_hit: bool,
    pub(crate) table_hit: bool,
}

impl Limiter {
    pub(crate) fn new(limits: &Limits) -> Limiter {
        Limiter {
            memory_cap: limits.memory_bytes,
            table_cap: limits.table_elements,
            instances: limits.instances,
            tables: limits.tables,
            memories: limits.memories,
            memory_total: 0,
            memory_hit: false,
            table_hit: false,
        }
    }
}

impl ResourceLimiter for Limiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let total = self
            .memory_total
            .saturating_sub(current)
            .saturating_add(desired);
        if total > self.memory_cap {
            self.memory_hit = true;
            return Ok(false);
        }
        self.memory_total = total;
        Ok(true)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > self.table_cap {
            self.table_hit = true;
            return Ok(false);
        }
        Ok(true)
    }

    fn instances(&self) -> usize {
        self.instances
    }

    fn tables(&self) -> usize {
        self.tables
    }

    fn memories(&self) -> usize {
        self.memories
    }
}

#[derive(Debug, Default)]
struct Counters {
    host_calls: u32,
    http: u32,
    llm: u32,
    messages: u32,
    log_lines: u32,
    open_secrets: usize,
}

/// The data of one call's `Store`.
pub(crate) struct CallState {
    pub(crate) plugin: Arc<str>,
    pub(crate) grants: Arc<Grants>,
    pub(crate) limits: Arc<Limits>,
    pub(crate) api: Arc<dyn HostApi>,
    pub(crate) table: ResourceTable,
    pub(crate) limiter: Limiter,
    pub(crate) deadline_at: Instant,
    pub(crate) deadline_hit: bool,
    /// The first fatal problem a host import found. It explains the trap
    /// that follows better than the trap itself.
    pub(crate) violation: Option<HostError>,
    counters: Counters,
}

type Ret<T> = wasmtime::Result<Result<T, PluginError>>;

/// Longest notification title and body accepted from a plugin.
const MAX_TITLE_BYTES: usize = 512;
const MAX_BODY_BYTES: usize = 16 << 10;
/// Longest vault reference.
const MAX_REFERENCE_BYTES: usize = 256;
/// Header limits for `http.fetch`.
const MAX_HEADERS: usize = 64;
const MAX_HEADER_BYTES: usize = 8 << 10;
/// Headers a plugin may not set: the HTTP client owns them, and letting a
/// plugin set `Host` would let it reach other virtual hosts.
const FORBIDDEN_HEADERS: [&str; 10] = [
    "host",
    "connection",
    "content-length",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "proxy-authorization",
    "proxy-connection",
    "keep-alive",
];

impl CallState {
    pub(crate) fn new(
        plugin: Arc<str>,
        grants: Arc<Grants>,
        limits: Arc<Limits>,
        api: Arc<dyn HostApi>,
    ) -> CallState {
        CallState {
            limiter: Limiter::new(&limits),
            deadline_at: Instant::now() + limits.deadline,
            plugin,
            grants,
            limits,
            api,
            table: ResourceTable::new(),
            deadline_hit: false,
            violation: None,
            counters: Counters::default(),
        }
    }

    /// Records a fatal problem and returns the trap that ends the call.
    fn fail(&mut self, err: HostError) -> wasmtime::Error {
        let trap = wasmtime::Error::msg(err.to_string());
        if self.violation.is_none() {
            self.violation = Some(err);
        }
        trap
    }

    fn deny(&mut self, needed: impl Into<String>, action: impl Into<String>) -> wasmtime::Error {
        self.fail(HostError::PermissionDenied {
            needed: needed.into(),
            action: action.into(),
        })
    }

    /// Counts one host call against the per-call budget.
    fn tick(&mut self, what: &str) -> wasmtime::Result<()> {
        self.counters.host_calls += 1;
        if self.counters.host_calls > self.limits.max_host_calls {
            let max = self.limits.max_host_calls;
            return Err(self.fail(HostError::Budget(format!(
                "more than {max} host calls in one call (last: {what})"
            ))));
        }
        Ok(())
    }
}

fn limit(msg: impl Into<String>) -> PluginError {
    PluginError::Limit(msg.into())
}

/// Truncates to at most `max` bytes on a char boundary.
fn truncate(s: &mut String, max: usize) {
    if s.len() > max {
        let mut cut = max;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
    }
}

impl types::Host for CallState {}

impl log::Host for CallState {
    async fn write(&mut self, level: log::Level, mut message: String) -> wasmtime::Result<()> {
        self.tick("log.write")?;
        self.counters.log_lines += 1;
        if self.counters.log_lines > self.limits.max_log_lines {
            return Ok(());
        }
        truncate(&mut message, self.limits.max_log_bytes);
        // One plugin line stays one kernel line.
        let message: String = message
            .chars()
            .map(|c| if c.is_control() && c != '\t' { ' ' } else { c })
            .collect();
        self.api.log(&self.plugin, level, &message).await;
        Ok(())
    }
}

impl clock::Host for CallState {
    async fn now_ms(&mut self) -> wasmtime::Result<i64> {
        self.tick("clock.now-ms")?;
        Ok(self.api.now_ms())
    }
}

impl CallState {
    fn kv_key(&self, key: &str) -> Result<(), PluginError> {
        if key.is_empty() {
            return Err(PluginError::Invalid("empty key".into()));
        }
        if key.len() > self.limits.max_kv_key_bytes {
            return Err(limit(format!(
                "key is {} bytes; the limit is {}",
                key.len(),
                self.limits.max_kv_key_bytes
            )));
        }
        Ok(())
    }
}

impl kv::Host for CallState {
    async fn get(&mut self, key: String) -> Ret<Option<Vec<u8>>> {
        self.tick("kv.get")?;
        if let Err(e) = self.kv_key(&key) {
            return Ok(Err(e));
        }
        Ok(self.api.kv_get(&self.plugin, &key).await)
    }

    async fn set(&mut self, key: String, value: Vec<u8>) -> Ret<()> {
        self.tick("kv.set")?;
        if let Err(e) = self.kv_key(&key) {
            return Ok(Err(e));
        }
        if value.len() > self.limits.max_kv_value_bytes {
            return Ok(Err(limit(format!(
                "value is {} bytes; the limit is {}",
                value.len(),
                self.limits.max_kv_value_bytes
            ))));
        }
        Ok(self.api.kv_set(&self.plugin, &key, value).await)
    }

    async fn remove(&mut self, key: String) -> Ret<()> {
        self.tick("kv.remove")?;
        if let Err(e) = self.kv_key(&key) {
            return Ok(Err(e));
        }
        Ok(self.api.kv_remove(&self.plugin, &key).await)
    }

    async fn list_keys(&mut self, prefix: String) -> Ret<Vec<String>> {
        self.tick("kv.list-keys")?;
        if prefix.len() > self.limits.max_kv_key_bytes {
            return Ok(Err(limit("prefix is longer than a key may be")));
        }
        Ok(self.api.kv_list(&self.plugin, &prefix).await)
    }
}

impl CallState {
    /// Checks `read:trades` and narrows the filter to the granted accounts.
    fn trade_filter(
        &mut self,
        mut filter: trades::Filter,
        action: &str,
    ) -> wasmtime::Result<(crate::TradeScope, trades::Filter)> {
        let Some(scope) = self.grants.trade_scope() else {
            return Err(self.deny("read:trades", action));
        };
        if let Some(allowed) = &scope.accounts {
            if let Some(other) = filter.accounts.iter().find(|a| !allowed.contains(*a)) {
                let needed = format!("read:trades{{accounts=[{other}]}}");
                return Err(self.deny(needed, format!("{action} on another account")));
            }
        }
        let max = self.limits.max_rows;
        filter.limit = Some(filter.limit.unwrap_or(max).min(max));
        Ok((scope, filter))
    }
}

impl trades::Host for CallState {
    async fn query(&mut self, filter: trades::Filter) -> Ret<Vec<types::Trade>> {
        self.tick("trades.query")?;
        let (scope, filter) = self.trade_filter(filter, "trades.query")?;
        let cap = filter.limit.unwrap_or(0) as usize;
        let api = self.api.clone();
        Ok(api
            .trades_query(&self.plugin, &scope, filter)
            .await
            .map(|mut rows| {
                rows.truncate(cap);
                rows
            }))
    }

    async fn fills(&mut self, filter: trades::Filter) -> Ret<Vec<types::Fill>> {
        self.tick("trades.fills")?;
        let (scope, filter) = self.trade_filter(filter, "trades.fills")?;
        let cap = filter.limit.unwrap_or(0) as usize;
        let api = self.api.clone();
        Ok(api
            .fills_query(&self.plugin, &scope, filter)
            .await
            .map(|mut rows| {
                rows.truncate(cap);
                rows
            }))
    }
}

impl http::Host for CallState {
    async fn fetch(&mut self, mut request: types::HttpRequest) -> Ret<types::HttpResponse> {
        self.tick("http.fetch")?;
        let url = match url::Url::parse(&request.url) {
            Ok(u) => u,
            Err(e) => return Ok(Err(PluginError::Invalid(format!("bad url: {e}")))),
        };
        let host = url.host_str().unwrap_or_default().to_string();
        if url.scheme() != "https" {
            return Err(self.deny(
                format!("net:{host} (https only)"),
                format!("http.fetch over {}", url.scheme()),
            ));
        }
        let domain = match url.host() {
            Some(url::Host::Domain(d)) => d.to_string(),
            Some(_) => {
                return Err(self.deny(
                    format!("net:{host}"),
                    "http.fetch to an IP address (grants name hosts)",
                ))
            }
            None => return Ok(Err(PluginError::Invalid("url has no host".into()))),
        };
        let port = url.port_or_known_default().unwrap_or(443);
        if !self.grants.allows_net(&domain, port) {
            let needed = if port == 443 {
                format!("net:{domain}")
            } else {
                format!("net:{domain}:{port}")
            };
            return Err(self.deny(needed, format!("http.fetch to {domain}")));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Ok(Err(PluginError::Invalid(
                "credentials in URLs are not allowed".into(),
            )));
        }
        self.counters.http += 1;
        if self.counters.http > self.limits.max_http_requests {
            return Ok(Err(limit(format!(
                "more than {} http.fetch calls in one call",
                self.limits.max_http_requests
            ))));
        }
        let max_body = self.limits.max_http_body_bytes;
        if request.body.len() > max_body {
            return Ok(Err(limit(format!(
                "request body is {} bytes; the limit is {max_body}",
                request.body.len()
            ))));
        }
        if request.headers.len() > MAX_HEADERS {
            return Ok(Err(limit("too many request headers")));
        }
        for (name, value) in &request.headers {
            let lower = name.to_ascii_lowercase();
            let token = !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
            if !token
                || value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
                || name.len() + value.len() > MAX_HEADER_BYTES
            {
                return Ok(Err(PluginError::Invalid(format!("bad header `{name}`"))));
            }
            if FORBIDDEN_HEADERS.contains(&lower.as_str()) {
                return Ok(Err(PluginError::Invalid(format!(
                    "header `{name}` is set by the host"
                ))));
            }
        }
        let mut url = url;
        url.set_fragment(None);
        request.url = url.into();
        let api = self.api.clone();
        let response = api.http_fetch(&self.plugin, request, max_body).await;
        Ok(match response {
            Ok(r) if r.body.len() > max_body => {
                Err(limit(format!("response body is over {max_body} bytes")))
            }
            other => other,
        })
    }
}

impl vault::HostSecret for CallState {
    async fn open(&mut self, reference: String) -> Ret<Resource<SecretRef>> {
        self.tick("vault.secret.open")?;
        if reference.is_empty()
            || reference.len() > MAX_REFERENCE_BYTES
            || !reference.bytes().all(|b| b.is_ascii_graphic())
        {
            return Ok(Err(PluginError::Invalid("bad secret reference".into())));
        }
        if !self.grants.allows_secret(&reference) {
            let scope = reference
                .split_once(':')
                .map_or(reference.as_str(), |(s, _)| s);
            return Err(self.deny(
                format!("secrets:sign:{scope}"),
                "vault.secret.open".to_string(),
            ));
        }
        if self.counters.open_secrets >= self.limits.max_open_secrets {
            return Ok(Err(limit("too many open vault handles")));
        }
        let api = self.api.clone();
        if let Err(e) = api.vault_open(&self.plugin, &reference).await {
            return Ok(Err(e));
        }
        let handle = self.table.push(SecretRef { reference })?;
        self.counters.open_secrets += 1;
        Ok(Ok(handle))
    }

    async fn reference(&mut self, this: Resource<SecretRef>) -> wasmtime::Result<String> {
        self.tick("vault.secret.reference")?;
        Ok(self.table.get(&this)?.reference.clone())
    }

    async fn sign(&mut self, this: Resource<SecretRef>, input: vault::SignInput) -> Ret<Vec<u8>> {
        self.tick("vault.secret.sign")?;
        let reference = self.table.get(&this)?.reference.clone();
        if !self.grants.allows_secret(&reference) {
            return Err(self.deny("secrets:sign", "vault.secret.sign"));
        }
        let size = match &input {
            vault::SignInput::HmacSha256(b) | vault::SignInput::Ed25519(b) => b.len(),
            vault::SignInput::Eip712(s) => s.len(),
        };
        if size > self.limits.max_http_body_bytes {
            return Ok(Err(limit("signing input is too large")));
        }
        let api = self.api.clone();
        Ok(api.vault_sign(&self.plugin, &reference, input).await)
    }

    async fn drop(&mut self, rep: Resource<SecretRef>) -> wasmtime::Result<()> {
        self.table.delete(rep)?;
        self.counters.open_secrets = self.counters.open_secrets.saturating_sub(1);
        Ok(())
    }
}

impl vault::Host for CallState {}

impl llm::Host for CallState {
    async fn complete(&mut self, request: llm::Request) -> Ret<llm::Completion> {
        self.tick("llm.complete")?;
        if !self.grants.allows_llm() {
            return Err(self.deny("llm:use", "llm.complete"));
        }
        self.counters.llm += 1;
        if self.counters.llm > self.limits.max_llm_requests {
            return Ok(Err(limit(format!(
                "more than {} llm.complete calls in one call",
                self.limits.max_llm_requests
            ))));
        }
        let size: usize = request.messages.iter().map(|m| m.content.len()).sum();
        if size > self.limits.max_output_bytes {
            return Ok(Err(limit("prompt is too large")));
        }
        let api = self.api.clone();
        Ok(api.llm_complete(&self.plugin, request).await)
    }
}

impl notify::Host for CallState {
    async fn send(&mut self, notification: types::Notification) -> Ret<()> {
        self.tick("notify.send")?;
        if !self.grants.allows_notify() {
            return Err(self.deny("notify:send", "notify.send"));
        }
        self.counters.messages += 1;
        if self.counters.messages > self.limits.max_messages {
            return Ok(Err(limit("too many messages in one call")));
        }
        if notification.title.len() > MAX_TITLE_BYTES || notification.body.len() > MAX_BODY_BYTES {
            return Ok(Err(limit("notification is too large")));
        }
        let api = self.api.clone();
        Ok(api.notify_send(&self.plugin, notification).await)
    }
}

impl events::Host for CallState {
    async fn emit(&mut self, name: String, version: u32, payload: String) -> Ret<()> {
        self.tick("events.emit")?;
        if !self.grants.allows_emit(&name, version) {
            return Err(self.deny(
                format!("[events] emit = [\"{name}@{version}\"]"),
                "events.emit",
            ));
        }
        self.counters.messages += 1;
        if self.counters.messages > self.limits.max_messages {
            return Ok(Err(limit("too many messages in one call")));
        }
        if payload.len() > self.limits.max_event_payload_bytes {
            return Ok(Err(limit(format!(
                "payload is {} bytes; the limit is {}",
                payload.len(),
                self.limits.max_event_payload_bytes
            ))));
        }
        let event = EventEnvelope {
            name,
            version,
            seq: None,
            ts_ms: self.api.now_ms(),
            payload,
        };
        let api = self.api.clone();
        Ok(api.events_emit(&self.plugin, event).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiter_counts_all_memories() {
        let limits = Limits {
            memory_bytes: 100,
            ..Limits::default()
        };
        let mut l = Limiter::new(&limits);
        assert!(l.memory_growing(0, 60, None).unwrap());
        assert!(!l.memory_growing(0, 60, None).unwrap());
        assert!(l.memory_hit);
        assert!(l.memory_growing(0, 40, None).unwrap());
        assert!(!l.memory_growing(40, 41, None).unwrap());
        assert!(!l.table_growing(0, limits.table_elements + 1, None).unwrap());
        assert!(l.table_hit);
    }

    #[test]
    fn truncation_respects_chars() {
        let mut s = "aé".repeat(10);
        truncate(&mut s, 2);
        assert_eq!(s, "a");
    }
}
