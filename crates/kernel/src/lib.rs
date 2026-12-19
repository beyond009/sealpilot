//! SealPilot kernel (RFC 0001): plugins, effects, services, events, storage, permissions and audit.
//!
//! A plugin implements [`Plugin`]; its `apply` gets a [`Ctx`], and everything it registers through the ctx is
//! an effect that the kernel undoes when the plugin is disabled, reconfigured or loses a required service.
//! Built-in plugins register themselves in [`BUILTIN`] with [`builtin!`].

use std::future::Future;
use std::pin::Pin;

pub mod adopt;
mod audit;
mod bus;
mod ctx;
mod effects;
mod egress;
mod error;
pub mod events;
mod http;
mod kernel;
mod llm;
mod manifest;
mod notify;
mod permissions;
mod secret_use;
mod services;
mod smtp;
mod storage;
pub mod testing;
mod transport;
mod vault;
mod webpush;

pub use adopt::{Adopted, AdoptedChanged, AdoptedRow, SealOps, SealedRows};
pub use audit::{Audit, AuditEntry};
pub use bus::{Event, Next, Query, Step, Waterfall, WaterfallFn};
pub use ctx::Ctx;
pub use effects::{EffectId, Scope};
pub use egress::{
    is_public_ip, EgressClient, EgressRequest, EgressResponse, Resolver, SecretPlacement,
    SystemResolver, SECRET_PLACEHOLDER,
};
pub use error::{KernelError, Result};
pub use http::{AllowAll, AuthCheck, DenyAll, HookLimits};
pub use kernel::{Kernel, KernelConfig, Limits, PluginState, PluginStatus, TappedEvent};
pub use llm::{
    privacy_filter, scan_secrets, strip_labels, LabelSource, LlmBackend, LlmGateway, LlmResponse,
    StaticLabels, LABEL_MASK,
};
pub use manifest::{
    table_prefix, validate_id, EventDecls, EventRef, Inject, LlmDecl, Localized, Manifest,
    PluginKind, ServiceDecl, Trust, KERNEL_API_MAJOR, RESERVED_PREFIXES,
};
pub use notify::{Notifier, NotifyReport};
pub use permissions::{Grants, Permission, Risk, RouteKind, READ_OBJECTS, UI_SLOTS, WRITE_OBJECTS};
pub use secret_use::HeldSecret;
pub use services::{Notification, NotifyChannel, NotifyLevel, Service, ServiceInfo, DEFAULT_NAME};
pub use smtp::{SmtpClient, SmtpRequest, Sourced};
pub use storage::{check_sql, Kv, Migration, PluginDb, SqlMode};
pub use transport::{
    EgressTransport, LettreSmtp, ReqwestTransport, SmtpTransport, SmtpWire, WireRequest,
};
pub use vault::{hmac_sha256, NoSecrets, SecretBackend, SecretBytes, SecretRef, VaultHandle};

#[doc(hidden)]
pub use linkme;

/// A boxed, sendable future.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A plugin. Built-ins are Rust types; WASM and process hosts wrap their plugins in this trait too.
pub trait Plugin: Send + Sync + 'static {
    /// The parsed `plugin.toml`; built-ins use [`manifest!`].
    fn manifest(&self) -> &'static Manifest;

    /// Registers the plugin's effects on `ctx`. Runs on its own task under `catch_unwind` and a timeout; an error
    /// or panic marks the plugin `Failed` and disposes whatever it registered.
    fn apply<'a>(&'a self, ctx: Ctx, config: serde_json::Value) -> BoxFuture<'a, Result<()>>;
}

/// Built-in plugins, collected at link time.
#[linkme::distributed_slice]
pub static BUILTIN: [fn() -> Box<dyn Plugin>];

/// Registers a built-in plugin constructor in [`BUILTIN`]:
///
/// ```ignore
/// sealpilot_kernel::builtin!(|| Box::new(MyPlugin));
/// ```
#[macro_export]
macro_rules! builtin {
    ($ctor:expr) => {
        const _: () = {
            #[$crate::linkme::distributed_slice($crate::BUILTIN)]
            #[linkme(crate = $crate::linkme)]
            static ENTRY: fn() -> ::std::boxed::Box<dyn $crate::Plugin> = $ctor;
        };
    };
}
