//! The kernel side of the host imports.
//!
//! The WASM host checks grants, budgets and sizes, then calls [`HostApi`].
//! The kernel implements it (RFC 0001, section 3: `Ctx::kv`, `Ctx::http`,
//! `Ctx::vault`, `Ctx::llm`, ...). An implementation still owns the checks
//! that need kernel state:
//!
//! - `http_fetch`: resolve DNS and refuse private, loopback, link-local and
//!   other special addresses (the host only refuses IP literals); do not
//!   follow redirects; stop reading after `max_body` bytes.
//! - `vault_*`: make sure the reference names a real secret of a kind the
//!   plugin may use, and never return secret material.
//! - `llm_complete`: run the privacy filter and the audit log.
//! - `notify_send`, `events_emit`: rate limits, reserved event names.
//!
//! Every method gets the calling plugin's id. Errors are [`PluginError`]
//! values and are passed to the guest as they are, so their messages must not
//! contain secrets.

use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;

use crate::grants::TradeScope;
use crate::{
    Completion, EventEnvelope, Fill, HttpRequest, HttpResponse, LlmRequest, LogLevel, Notification,
    PluginError, SignInput, Trade, TradeFilter,
};

/// What the kernel provides to WASM plugins. One implementation serves every
/// plugin; calls arrive concurrently.
#[async_trait]
pub trait HostApi: Send + Sync + 'static {
    /// `log.write`. `message` is already truncated to the plugin's limit.
    async fn log(&self, plugin: &str, level: LogLevel, message: &str);

    /// `clock.now-ms`: wall-clock time in Unix milliseconds.
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64)
    }

    /// `trades.query`. The host has already checked `read:trades` and
    /// narrowed `filter.accounts` to `scope`; an empty list means every
    /// account in `scope`. `filter.limit` is set and capped.
    async fn trades_query(
        &self,
        plugin: &str,
        scope: &TradeScope,
        filter: TradeFilter,
    ) -> Result<Vec<Trade>, PluginError>;

    /// `trades.fills`, under the same rules as [`HostApi::trades_query`].
    async fn fills_query(
        &self,
        plugin: &str,
        scope: &TradeScope,
        filter: TradeFilter,
    ) -> Result<Vec<Fill>, PluginError>;

    /// `kv.get` in the plugin's own namespace.
    async fn kv_get(&self, plugin: &str, key: &str) -> Result<Option<Vec<u8>>, PluginError>;

    /// `kv.set` in the plugin's own namespace. Sizes are already checked.
    async fn kv_set(&self, plugin: &str, key: &str, value: Vec<u8>) -> Result<(), PluginError>;

    /// `kv.remove` in the plugin's own namespace.
    async fn kv_remove(&self, plugin: &str, key: &str) -> Result<(), PluginError>;

    /// `kv.list-keys` in the plugin's own namespace, sorted.
    async fn kv_list(&self, plugin: &str, prefix: &str) -> Result<Vec<String>, PluginError>;

    /// `http.fetch`. The URL is `https`, its host is granted and is not an IP
    /// literal; the request body is within limits. Read at most `max_body`
    /// response bytes and return `PluginError::Limit` past that.
    async fn http_fetch(
        &self,
        plugin: &str,
        request: HttpRequest,
        max_body: usize,
    ) -> Result<HttpResponse, PluginError>;

    /// `vault.secret.open`. The plugin holds `secrets:sign:<scope>` for the
    /// reference's scope. Return `PluginError::NotFound` for an unknown
    /// reference.
    async fn vault_open(&self, plugin: &str, reference: &str) -> Result<(), PluginError>;

    /// `vault.secret.sign` with a reference the plugin opened in this call.
    async fn vault_sign(
        &self,
        plugin: &str,
        reference: &str,
        input: SignInput,
    ) -> Result<Vec<u8>, PluginError>;

    /// `llm.complete`; the plugin holds `llm:use`.
    async fn llm_complete(
        &self,
        plugin: &str,
        request: LlmRequest,
    ) -> Result<Completion, PluginError>;

    /// `notify.send`; the plugin holds `notify:send`.
    async fn notify_send(
        &self,
        plugin: &str,
        notification: Notification,
    ) -> Result<(), PluginError>;

    /// `events.emit`; `name@version` is in the plugin's emit list and the
    /// payload is within limits (but not yet parsed).
    async fn events_emit(&self, plugin: &str, event: EventEnvelope) -> Result<(), PluginError>;
}
