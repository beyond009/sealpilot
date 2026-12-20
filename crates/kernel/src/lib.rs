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
pub mod exchange;
mod http;
pub mod journal;
mod kernel;
mod legacy;
mod llm;
pub mod llm_route;
mod manifest;
mod notify;
mod oauth;
mod permissions;
pub mod review;
pub mod rules;
mod secret_use;
mod services;
mod smtp;
mod storage;
pub mod stores;
pub mod testing;
mod trade_write;
mod transport;
mod vault;
mod webpush;
mod ws;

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
pub use exchange::{AdapterError, ExchangeAdapter, HistorySync};
pub use http::{AllowAll, AuthCheck, DenyAll, HookLimits};
pub use journal::{
    AlertQuery, AlertRecord, Journal, JournalStatus, JournalStore, LiveView, LiveViewPosition,
    NoteRecord, NoteStore, PlanRecord, PlanStore, StopRecord, StopSource,
};
pub use kernel::{
    hears_tests, system_clock, validate_config, Kernel, KernelConfig, Limits, PluginState,
    PluginStatus, TappedEvent, TEST_HEARS,
};
pub use legacy::LegacySetting;
pub use llm::{
    privacy_filter, scan_secrets, strip_labels, LabelSource, LlmBackend, LlmGateway, LlmResponse,
    StaticLabels, LABEL_MASK,
};
pub use llm_route::{
    llm_origin, provider_for, LlmAnswer, LlmChat, LlmConnection, LlmFailure, LlmFeature, LlmHttp,
    LlmHttpRequest, LlmHttpResponse, LlmHttpStream, LlmKey, LlmKeyAt, LlmMeter, LlmPolicy,
    LlmProvider, LlmRoute, LlmToolDef, LlmTools, LlmUsage, NoLlmTools,
};
pub use manifest::{
    table_prefix, valid_adopted_table, valid_rpc_method, validate_id, EventDecls, EventRef, Inject,
    LlmDecl, Localized, Manifest, PluginKind, ServiceDecl, Trust, KERNEL_API_MAJOR,
    RESERVED_PREFIXES, WASM_WORLDS,
};
pub use notify::{Notifier, NotifyReport};
pub use oauth::{OAuth2Grant, OAuth2Scopes, ScopeProbe, TokenBody};
pub use permissions::{Grants, Permission, Risk, RouteKind, READ_OBJECTS, UI_SLOTS, WRITE_OBJECTS};
pub use review::{BenchResult, ReportSection, TradeBench};
pub use rules::{RuleEngine, RuleInfo, RuleSet, RULESET_VERSION};
pub use secret_use::HeldSecret;
pub use services::{Notification, NotifyChannel, NotifyLevel, Service, ServiceInfo, DEFAULT_NAME};
pub use smtp::{SmtpClient, SmtpRequest, Sourced};
pub use storage::{
    check_sql, check_sql_in, AppliedMigration, Kv, Migration, Namespace, PluginDb, SqlMode,
};
pub use stores::{
    may_hear, trade_scope, AccountInfo, AccountStore, Accounts, AddCounts, CheckinRecord,
    CheckinStore, DailyNote, FillQuery, FillRecord, HealthDayRecord, HealthLink, HealthLinkState,
    HealthSend, HealthStore, IncomeRecord, LivePosition, Locale, TradeQuery, TradeStore, Trades,
    TripRecord, JOURNAL_EVENTS, MAX_ROWS, TRADE_EVENTS, WRITE_SERVICES,
};
pub use trade_write::{
    HistoryJob, SyncStatus, TradeWriter, TradeWrites, MANUAL_KIND, TRADE_WRITERS,
};
pub use transport::{
    EgressStream, EgressTransport, LettreSmtp, ReqwestTransport, SmtpTransport, SmtpWire,
    WireRequest,
};
pub use vault::{
    hmac_sha256, hmac_sha512_b64key, NoSecrets, SecretBackend, SecretBytes, SecretRef, VaultHandle,
};
pub use ws::{TungsteniteWs, WsClient, WsConn, WsMessage, WsTarget, WsTransport, WsWire};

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

    /// The JSON Schema of the plugin's configuration. [`Kernel::configure`] refuses a configuration that does
    /// not validate, and the plugin manager renders its form from it. Built-ins usually derive it with
    /// `schemars`. `None` accepts any JSON object.
    fn config_schema(&self) -> Option<serde_json::Value> {
        None
    }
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
