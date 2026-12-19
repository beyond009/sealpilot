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

use crate::checks::{self, Check};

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

    /// A failed shared check: a denial traps the call, anything else is the plugin's error value.
    fn checked<T>(&mut self, r: Result<T, Check>) -> wasmtime::Result<Result<T, PluginError>> {
        match r {
            Ok(v) => Ok(Ok(v)),
            Err(Check::Denied { needed, action }) => Err(self.deny(needed, action)),
            Err(Check::Refused(e)) => Ok(Err(e)),
        }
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

impl kv::Host for CallState {
    async fn get(&mut self, key: String) -> Ret<Option<Vec<u8>>> {
        self.tick("kv.get")?;
        if let Err(e) = checks::kv_key(&self.limits, &key) {
            return Ok(Err(e));
        }
        Ok(self.api.kv_get(&self.plugin, &key).await)
    }

    async fn set(&mut self, key: String, value: Vec<u8>) -> Ret<()> {
        self.tick("kv.set")?;
        if let Err(e) = checks::kv_key(&self.limits, &key) {
            return Ok(Err(e));
        }
        if let Err(e) = checks::kv_value(&self.limits, value.len()) {
            return Ok(Err(e));
        }
        Ok(self.api.kv_set(&self.plugin, &key, value).await)
    }

    async fn remove(&mut self, key: String) -> Ret<()> {
        self.tick("kv.remove")?;
        if let Err(e) = checks::kv_key(&self.limits, &key) {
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
        filter: trades::Filter,
        action: &str,
    ) -> wasmtime::Result<(crate::TradeScope, trades::Filter)> {
        match checks::trade_filter(&self.grants, &self.limits, filter, action) {
            Ok(v) => Ok(v),
            Err(Check::Denied { needed, action }) => Err(self.deny(needed, action)),
            Err(Check::Refused(e)) => Err(self.fail(HostError::Internal(format!("{e:?}")))),
        }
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
    async fn fetch(&mut self, request: types::HttpRequest) -> Ret<types::HttpResponse> {
        self.tick("http.fetch")?;
        let r = checks::http_request(&self.grants, &self.limits, request);
        let request = match self.checked(r)? {
            Ok(r) => r,
            Err(e) => return Ok(Err(e)),
        };
        self.counters.http += 1;
        if self.counters.http > self.limits.max_http_requests {
            return Ok(Err(limit(format!(
                "more than {} http.fetch calls in one call",
                self.limits.max_http_requests
            ))));
        }
        let max_body = self.limits.max_http_body_bytes;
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
        let r = checks::secret_reference(&self.grants, &reference);
        if let Err(e) = self.checked(r)? {
            return Ok(Err(e));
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
        let r = checks::llm_request(&self.grants, &self.limits, &request);
        if let Err(e) = self.checked(r)? {
            return Ok(Err(e));
        }
        self.counters.llm += 1;
        if self.counters.llm > self.limits.max_llm_requests {
            return Ok(Err(limit(format!(
                "more than {} llm.complete calls in one call",
                self.limits.max_llm_requests
            ))));
        }
        let api = self.api.clone();
        Ok(api.llm_complete(&self.plugin, request).await)
    }
}

impl notify::Host for CallState {
    async fn send(&mut self, notification: types::Notification) -> Ret<()> {
        self.tick("notify.send")?;
        let r = checks::notification(&self.grants, &notification);
        if let Err(e) = self.checked(r)? {
            return Ok(Err(e));
        }
        self.counters.messages += 1;
        if self.counters.messages > self.limits.max_messages {
            return Ok(Err(limit("too many messages in one call")));
        }
        let api = self.api.clone();
        Ok(api.notify_send(&self.plugin, notification).await)
    }
}

impl events::Host for CallState {
    async fn emit(&mut self, name: String, version: u32, payload: String) -> Ret<()> {
        self.tick("events.emit")?;
        let r = checks::emit(&self.grants, &self.limits, &name, version, payload.len());
        if let Err(e) = self.checked(r)? {
            return Ok(Err(e));
        }
        self.counters.messages += 1;
        if self.counters.messages > self.limits.max_messages {
            return Ok(Err(limit("too many messages in one call")));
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
