//! Resource limits and host configuration.

use std::path::PathBuf;
use std::time::Duration;

/// Per-plugin limits. Every call gets a fresh store with these limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// Wall-clock deadline for one call, including `init`, host imports and
    /// instantiation. Default 2 s.
    pub deadline: Duration,
    /// Linear memory cap across all memories of the instance. Default 64 MiB.
    pub memory_bytes: usize,
    /// Cap on elements of any one table. Default 20 000.
    pub table_elements: usize,
    /// Core and component instances per store. Default 32.
    pub instances: usize,
    /// Tables per store. Default 16.
    pub tables: usize,
    /// Linear memories per store. Default 4.
    pub memories: usize,
    /// Cap on a call's return value (strings, lists). Default 1 MiB.
    pub max_output_bytes: usize,
    /// Cap on HTTP bodies: `http.fetch` requests and responses, and
    /// `routes.handle` responses. Default 1 MiB.
    pub max_http_body_bytes: usize,
    /// Host import calls per call. Default 4096.
    pub max_host_calls: u32,
    /// `http.fetch` calls per call. Default 16.
    pub max_http_requests: u32,
    /// `llm.complete` calls per call. Default 4.
    pub max_llm_requests: u32,
    /// `notify.send` and `events.emit` calls per call. Default 16.
    pub max_messages: u32,
    /// `log.write` lines per call; later lines are dropped. Default 256.
    pub max_log_lines: u32,
    /// Bytes per log line; longer lines are truncated. Default 4 KiB.
    pub max_log_bytes: usize,
    /// KV key size. Default 256 bytes.
    pub max_kv_key_bytes: usize,
    /// KV value size. Default 64 KiB.
    pub max_kv_value_bytes: usize,
    /// `events.emit` payload size. Default 64 KiB.
    pub max_event_payload_bytes: usize,
    /// Cap on rows from `trades.query` and `trades.fills`. Default 10 000.
    pub max_rows: u32,
    /// Vault handles open at once. Default 16.
    pub max_open_secrets: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            deadline: Duration::from_secs(2),
            memory_bytes: 64 << 20,
            table_elements: 20_000,
            instances: 32,
            tables: 16,
            memories: 4,
            max_output_bytes: 1 << 20,
            max_http_body_bytes: 1 << 20,
            max_host_calls: 4096,
            max_http_requests: 16,
            max_llm_requests: 4,
            max_messages: 16,
            max_log_lines: 256,
            max_log_bytes: 4 << 10,
            max_kv_key_bytes: 256,
            max_kv_value_bytes: 64 << 10,
            max_event_payload_bytes: 64 << 10,
            max_rows: 10_000,
            max_open_secrets: 16,
        }
    }
}

/// Where compiled machine code is cached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompileCache {
    /// Compile on every load.
    Disabled,
    /// wasmtime's default per-user cache directory.
    System,
    /// A directory of our own. It must be writable only by the SealPilot
    /// user: whoever can write there can inject machine code.
    Dir(PathBuf),
}

/// When repeated failures disable a plugin (RFC 0001, section 3: three
/// failures within ten minutes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailurePolicy {
    pub max_failures: u32,
    pub window: Duration,
}

impl Default for FailurePolicy {
    fn default() -> Self {
        FailurePolicy {
            max_failures: 3,
            window: Duration::from_secs(600),
        }
    }
}

/// Host-wide configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostConfig {
    /// Limits for plugins that do not bring their own.
    pub limits: Limits,
    /// Epoch tick. The deadline is checked, and running guest code yields to
    /// the async executor, once per tick. Default 10 ms.
    pub epoch_tick: Duration,
    /// Native stack available to guest code. Default 512 KiB.
    pub max_wasm_stack: usize,
    /// Component size cap, checked before parsing. Default 16 MiB.
    pub max_component_bytes: usize,
    /// Calls running at once across all plugins; further calls wait.
    /// Bounds host memory at about this many times `Limits::memory_bytes`.
    /// Default 8.
    pub max_concurrent_calls: usize,
    /// Compile cache. Default [`CompileCache::System`] with the `cache`
    /// feature, [`CompileCache::Disabled`] without it (the other variants
    /// then make [`crate::WasmHost::new`] fail).
    pub cache: CompileCache,
    /// Auto-disable policy. `None` only counts failures and leaves the
    /// decision to the caller. Default: 3 failures in 10 minutes.
    pub failure_policy: Option<FailurePolicy>,
}

impl Default for HostConfig {
    fn default() -> Self {
        HostConfig {
            limits: Limits::default(),
            epoch_tick: Duration::from_millis(10),
            max_wasm_stack: 512 << 10,
            max_component_bytes: crate::inspect::DEFAULT_MAX_COMPONENT_BYTES,
            max_concurrent_calls: 8,
            cache: if cfg!(feature = "cache") {
                CompileCache::System
            } else {
                CompileCache::Disabled
            },
            failure_policy: Some(FailurePolicy::default()),
        }
    }
}
