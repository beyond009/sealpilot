//! SealPilot's WebAssembly plugin host (RFC 0001, section 10).
//!
//! Plugins are WebAssembly components that target one world of the WIT
//! package `sealpilot:plugin@0.1.0` (`wit/sealpilot-plugin.wit`). The host:
//!
//! - links **no WASI**: a plugin sees only the `sealpilot:plugin` imports;
//! - runs [`inspect`] before compiling anything, and rejects components whose
//!   imports are outside the allowlist of their world;
//! - checks the plugin's [`Grants`] in every import before calling the
//!   kernel through [`HostApi`];
//! - runs every call in a fresh `Store` with a memory/table/instance
//!   [`Limits`], an epoch deadline (2 s by default) that also yields to the
//!   executor every tick, and caps on return values and HTTP bodies;
//! - maps traps, deadlines, memory exhaustion and permission violations to
//!   typed [`HostError`]s and counts failures per plugin.
//!
//! See `README.md` for the security model.
//!
//! Without the default `runtime` feature, the crate offers only [`inspect`]
//! and [`Grants`], with no wasmtime dependency.

pub mod grants;
pub mod inspect;

pub use grants::{GrantError, Grants, Permission, RouteKind, TradeScope};
pub use inspect::{inspect, inspect_with_limit, ComponentReport, InspectError, World};

#[cfg(feature = "runtime")]
mod api;
#[cfg(feature = "runtime")]
pub mod checks;
#[cfg(feature = "runtime")]
mod error;
#[cfg(feature = "harness")]
pub mod harness;
#[cfg(feature = "runtime")]
mod host;
#[cfg(feature = "runtime")]
mod limits;
#[cfg(feature = "runtime")]
mod state;

#[cfg(feature = "runtime")]
pub use api::HostApi;
#[cfg(feature = "runtime")]
pub use error::HostError;
#[cfg(feature = "runtime")]
pub use host::{Call, PluginSpec, PluginStatus, Reply, WasmHost};
#[cfg(feature = "runtime")]
pub use limits::{CompileCache, FailurePolicy, HostConfig, Limits};
#[cfg(feature = "runtime")]
pub use state::SecretRef;

/// Bindings generated from `wit/sealpilot-plugin.wit` (world `host`: every
/// import and every export).
#[cfg(feature = "runtime")]
pub mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "host",
        imports: { default: async | trappable },
        exports: { default: async },
        with: { "sealpilot:plugin/vault.secret": crate::state::SecretRef },
        additional_derives: [PartialEq],
    });
}

#[cfg(feature = "runtime")]
pub use bindings::exports::sealpilot::plugin::{
    exchange::Balance,
    rules::{Evaluation, Violation},
    tool::ToolSpec,
};
#[cfg(feature = "runtime")]
pub use bindings::sealpilot::plugin::{
    llm::{Completion, Message as LlmMessage, Request as LlmRequest, Role as LlmRole},
    log::Level as LogLevel,
    trades::Filter as TradeFilter,
    types::{
        Dir, Error as PluginError, EventEnvelope, Fill, HttpRequest, HttpResponse, Method,
        Notification, PosSide, Position, Severity, Side, Trade,
    },
    vault::SignInput,
};
