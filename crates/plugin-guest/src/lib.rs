//! Guest SDK for SealPilot WASM plugins.
//!
//! A plugin is a Rust `cdylib` built for `wasm32-unknown-unknown` and turned
//! into a component. It targets one world of `sealpilot:plugin@0.1.0`, picked
//! with a cargo feature of this crate: `analyzer`, `channel`,
//! `exchange-adapter`, `rule-engine` or `ai-tool`.
//!
//! ```ignore
//! use sealpilot_plugin::prelude::*;
//!
//! #[derive(Default, serde::Deserialize)]
//! struct Config { days: u32 }
//!
//! struct Stats { cfg: Config }
//!
//! impl Plugin for Stats {
//!     type Config = Config;
//!     fn new(cfg: Config) -> Result<Self> { Ok(Stats { cfg }) }
//! }
//!
//! impl Analyzer for Stats {
//!     fn analyze(&mut self, _input: &str) -> Result<String> {
//!         let trades = trades::query(&TradeFilter::all())?;
//!         json::to_string(&trades.len())
//!     }
//! }
//!
//! sealpilot_plugin::export_analyzer!(Stats);
//! ```
//!
//! How a call runs: the host makes a fresh instance, calls `init` with the
//! plugin's JSON configuration (the SDK parses it into `Plugin::Config` and
//! calls `Plugin::new`), then calls one export, which the SDK forwards to the
//! trait method on that value. Nothing survives the call; keep state in
//! [`kv`].
//!
//! Every import below is checked against the plugin's permissions by the
//! host. Calling one without its permission ends the call with a trap, so
//! declare what you use in `plugin.toml`. The world limits what can be
//! imported at all: a `channel` plugin that calls [`trades::query`] builds,
//! but the host (and the marketplace CI) reject the component.

#![deny(missing_docs)]

extern crate self as sealpilot_plugin;

use std::any::Any;
use std::cell::RefCell;

use serde::de::DeserializeOwned;
use serde::Serialize;

/// Bindings for every host import, generated from the `imports` world.
#[doc(hidden)]
pub mod wit {
    wit_bindgen::generate!({
        path: "wit",
        world: "imports",
        generate_unused_types: true,
        runtime_path: "sealpilot_plugin::__private::wit_bindgen::rt",
    });
}

use wit::sealpilot::plugin::types;

pub use types::{
    Dir, Error, EventEnvelope as Event, Fill, HttpRequest as Request, HttpResponse as Response,
    Method, Notification, PosSide, Position, Severity, Side, Trade,
};
pub use wit::sealpilot::plugin::trades::Filter as TradeFilter;

/// `Result` with the plugin [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    /// `error.invalid`: bad input.
    pub fn invalid(msg: impl Into<String>) -> Error {
        Error::Invalid(msg.into())
    }
    /// `error.not-found`.
    pub fn not_found(msg: impl Into<String>) -> Error {
        Error::NotFound(msg.into())
    }
    /// `error.unavailable`: an upstream failed.
    pub fn unavailable(msg: impl Into<String>) -> Error {
        Error::Unavailable(msg.into())
    }
    /// `error.internal`.
    pub fn internal(msg: impl Into<String>) -> Error {
        Error::Internal(msg.into())
    }
    /// `error.limit`.
    pub fn limit(msg: impl Into<String>) -> Error {
        Error::Limit(msg.into())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Error {
        Error::Invalid(format!("json: {e}"))
    }
}

/// Which mount a route request came through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteKind {
    /// `/api/p/<id>/`, owner session.
    Api,
    /// `/hook/<id>/`, public with a token.
    Hook,
}

/// JSON helpers that map errors to [`Error::Invalid`].
pub mod json {
    use super::*;

    /// Parses JSON.
    pub fn parse<T: DeserializeOwned>(s: &str) -> Result<T> {
        Ok(serde_json::from_str(s)?)
    }

    /// Parses JSON bytes.
    pub fn parse_bytes<T: DeserializeOwned>(b: &[u8]) -> Result<T> {
        Ok(serde_json::from_slice(b)?)
    }

    /// Serializes to a JSON string.
    pub fn to_string<T: Serialize + ?Sized>(v: &T) -> Result<String> {
        serde_json::to_string(v).map_err(|e| Error::internal(format!("json: {e}")))
    }

    /// Parses a plugin configuration: empty, `null` or `{}` (what the host
    /// sends when nothing is set) gives the default.
    pub fn config<T: DeserializeOwned + Default>(s: &str) -> Result<T> {
        let t = s.trim();
        if t.is_empty() || t == "null" || t == "{}" {
            return Ok(T::default());
        }
        serde_json::from_str(t).map_err(|e| Error::invalid(format!("config: {e}")))
    }
}

impl Request {
    /// A GET request.
    pub fn get(url: impl Into<String>) -> Request {
        Request {
            method: Method::Get,
            url: url.into(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// A POST request with a body.
    pub fn post(url: impl Into<String>, body: impl Into<Vec<u8>>) -> Request {
        Request {
            method: Method::Post,
            url: url.into(),
            headers: Vec::new(),
            body: body.into(),
        }
    }

    /// A POST request with a JSON body.
    pub fn post_json<T: Serialize + ?Sized>(url: impl Into<String>, v: &T) -> Result<Request> {
        Ok(Request::post(url, json::to_string(v)?).header("content-type", "application/json"))
    }

    /// Adds a header.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Request {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// The path without the query, for route requests.
    pub fn path(&self) -> &str {
        self.url.split(['?', '#']).next().unwrap_or_default()
    }

    /// The first query parameter called `name` (not percent-decoded).
    pub fn query(&self, name: &str) -> Option<&str> {
        let q = self.url.split_once('?')?.1;
        let q = q.split('#').next().unwrap_or_default();
        q.split('&').find_map(|kv| match kv.split_once('=') {
            Some((k, v)) if k == name => Some(v),
            None if kv == name => Some(""),
            _ => None,
        })
    }

    /// The first header called `name`, case-insensitively.
    pub fn header_value(&self, name: &str) -> Option<&str> {
        header_value(&self.headers, name)
    }
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

impl Response {
    /// A response with a body.
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Response {
        Response {
            status,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    /// A `text/plain` response.
    pub fn text(status: u16, body: impl Into<String>) -> Response {
        Response::new(status, body.into().into_bytes())
            .header("content-type", "text/plain; charset=utf-8")
    }

    /// An `application/json` response.
    pub fn json<T: Serialize + ?Sized>(status: u16, v: &T) -> Result<Response> {
        Ok(Response::new(status, json::to_string(v)?).header("content-type", "application/json"))
    }

    /// `404 Not Found`.
    pub fn not_found() -> Response {
        Response::text(404, "not found")
    }

    /// Adds a header.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Response {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// The first header called `name`, case-insensitively.
    pub fn header_value(&self, name: &str) -> Option<&str> {
        header_value(&self.headers, name)
    }

    /// Whether the status is 2xx.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The body as UTF-8 text (lossy).
    pub fn text_body(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// Parses the body as JSON.
    pub fn json_body<T: DeserializeOwned>(&self) -> Result<T> {
        json::parse_bytes(&self.body)
    }
}

impl TradeFilter {
    /// Every granted account, no other filter, the host's row cap.
    pub fn all() -> TradeFilter {
        TradeFilter {
            accounts: Vec::new(),
            inst: None,
            base: None,
            dir: None,
            from_ms: None,
            to_ms: None,
            limit: None,
        }
    }

    /// Only these accounts.
    pub fn accounts<I: IntoIterator<Item = S>, S: Into<String>>(mut self, a: I) -> TradeFilter {
        self.accounts = a.into_iter().map(Into::into).collect();
        self
    }

    /// From this time (inclusive), Unix ms.
    pub fn since(mut self, ms: i64) -> TradeFilter {
        self.from_ms = Some(ms);
        self
    }

    /// Before this time (exclusive), Unix ms.
    pub fn until(mut self, ms: i64) -> TradeFilter {
        self.to_ms = Some(ms);
        self
    }

    /// Only this base asset.
    pub fn base(mut self, base: impl Into<String>) -> TradeFilter {
        self.base = Some(base.into());
        self
    }

    /// At most this many rows.
    pub fn limit(mut self, n: u32) -> TradeFilter {
        self.limit = Some(n);
        self
    }
}

impl Notification {
    /// A notification with no link or tag.
    pub fn new(severity: Severity, title: impl Into<String>, body: impl Into<String>) -> Self {
        Notification {
            title: title.into(),
            body: body.into(),
            severity,
            link: None,
            tag: None,
        }
    }
}

/// Logging (`log`). Always allowed.
pub mod log {
    use crate::wit::sealpilot::plugin::log as raw;
    pub use raw::Level;

    /// Writes one line at `level`.
    pub fn write(level: Level, message: &str) {
        raw::write(level, message)
    }
    /// Writes at `debug`.
    pub fn debug(message: &str) {
        write(Level::Debug, message)
    }
    /// Writes at `info`.
    pub fn info(message: &str) {
        write(Level::Info, message)
    }
    /// Writes at `warn`.
    pub fn warn(message: &str) {
        write(Level::Warn, message)
    }
    /// Writes at `error`.
    pub fn error(message: &str) {
        write(Level::Error, message)
    }
}

/// `format!`-style logging: `sp_log!(info, "{} trades", n)`.
#[macro_export]
macro_rules! sp_log {
    ($level:ident, $($arg:tt)+) => {
        $crate::log::$level(&::std::format!($($arg)+))
    };
}

/// Host time (`clock`). Always allowed.
pub mod clock {
    /// Wall-clock time, Unix milliseconds.
    pub fn now_ms() -> i64 {
        crate::wit::sealpilot::plugin::clock::now_ms()
    }
}

/// The plugin's private key-value store (`kv`). Always allowed.
pub mod kv {
    use super::*;
    use crate::wit::sealpilot::plugin::kv as raw;

    /// Reads raw bytes.
    pub fn get(key: &str) -> Result<Option<Vec<u8>>> {
        raw::get(key)
    }
    /// Writes raw bytes.
    pub fn set(key: &str, value: &[u8]) -> Result<()> {
        raw::set(key, value)
    }
    /// Removes a key.
    pub fn remove(key: &str) -> Result<()> {
        raw::remove(key)
    }
    /// Lists keys with a prefix.
    pub fn list(prefix: &str) -> Result<Vec<String>> {
        raw::list_keys(prefix)
    }
    /// Reads and parses a JSON value.
    pub fn get_json<T: DeserializeOwned>(key: &str) -> Result<Option<T>> {
        get(key)?.map(|b| json::parse_bytes(&b)).transpose()
    }
    /// Serializes and writes a JSON value.
    pub fn set_json<T: Serialize + ?Sized>(key: &str, value: &T) -> Result<()> {
        set(key, json::to_string(value)?.as_bytes())
    }
}

/// The trade data plane (`trades`). Needs `read:trades`.
pub mod trades {
    use super::*;
    use crate::wit::sealpilot::plugin::trades as raw;

    /// Closed round trips, newest first.
    pub fn query(filter: &TradeFilter) -> Result<Vec<Trade>> {
        raw::query(filter)
    }
    /// Fills, newest first.
    pub fn fills(filter: &TradeFilter) -> Result<Vec<Fill>> {
        raw::fills(filter)
    }
}

/// Outbound HTTPS (`http`). Needs `net:<host>`.
pub mod http {
    use super::*;

    /// Sends a request.
    pub fn fetch(request: &Request) -> Result<Response> {
        crate::wit::sealpilot::plugin::http::fetch(request)
    }
    /// GET a URL.
    pub fn get(url: &str) -> Result<Response> {
        fetch(&Request::get(url))
    }
    /// POST JSON and return the response.
    pub fn post_json<T: Serialize + ?Sized>(url: &str, body: &T) -> Result<Response> {
        fetch(&Request::post_json(url, body)?)
    }
}

/// Signing through the vault (`vault`). Needs `secrets:sign:<scope>`.
pub mod vault {
    use super::*;
    use crate::wit::sealpilot::plugin::vault as raw;
    pub use raw::SignInput;

    /// A handle to a secret the plugin never sees.
    pub struct Secret(raw::Secret);

    impl Secret {
        /// Opens `<scope>:<name>`, for example `exchange:<account-id>`.
        pub fn open(reference: &str) -> Result<Secret> {
            raw::Secret::open(reference).map(Secret)
        }
        /// The reference this handle was opened with.
        pub fn reference(&self) -> String {
            self.0.reference()
        }
        /// HMAC-SHA256 over `data`.
        pub fn hmac_sha256(&self, data: &[u8]) -> Result<Vec<u8>> {
            self.0.sign(&SignInput::HmacSha256(data.to_vec()))
        }
        /// Ed25519 over `data`.
        pub fn ed25519(&self, data: &[u8]) -> Result<Vec<u8>> {
            self.0.sign(&SignInput::Ed25519(data.to_vec()))
        }
        /// EIP-712 over a typed-data JSON document.
        pub fn eip712(&self, typed_data: &str) -> Result<Vec<u8>> {
            self.0.sign(&SignInput::Eip712(typed_data.to_string()))
        }
    }
}

/// Model requests through the gateway (`llm`). Needs `llm:use`.
pub mod llm {
    use super::*;
    use crate::wit::sealpilot::plugin::llm as raw;
    pub use raw::{Completion, Message, Request, Role};

    /// Runs one completion.
    pub fn complete(request: &Request) -> Result<Completion> {
        raw::complete(request)
    }

    /// One user prompt, with an optional system prompt; returns the text.
    pub fn ask(purpose: &str, system: Option<&str>, prompt: &str) -> Result<String> {
        let mut messages = Vec::new();
        if let Some(s) = system {
            messages.push(Message {
                role: Role::System,
                content: s.to_string(),
            });
        }
        messages.push(Message {
            role: Role::User,
            content: prompt.to_string(),
        });
        complete(&Request {
            messages,
            max_tokens: None,
            temperature: None,
            purpose: purpose.to_string(),
        })
        .map(|c| c.text)
    }
}

/// Messages to the owner (`notify`). Needs `notify:send`.
pub mod notify {
    use super::*;

    /// Sends a notification to every enabled channel.
    pub fn send(notification: &Notification) -> Result<()> {
        crate::wit::sealpilot::plugin::notify::send(notification)
    }
}

/// Event emission (`events`). The event must be in `[events] emit`.
pub mod events {
    use super::*;

    /// Emits `name@version` with a JSON payload.
    pub fn emit<T: Serialize + ?Sized>(name: &str, version: u32, payload: &T) -> Result<()> {
        crate::wit::sealpilot::plugin::events::emit(name, version, &json::to_string(payload)?)
    }
}

/// A plugin. `new` runs at the start of every call with the parsed config.
pub trait Plugin: Sized + 'static {
    /// The configuration, parsed from JSON. Empty config gives `Default`.
    type Config: DeserializeOwned + Default;

    /// Builds the plugin for one call.
    fn new(config: Self::Config) -> Result<Self>;

    /// Handles an event from `[events] listen`. Ignores it by default.
    fn on_event(&mut self, event: Event) -> Result<()> {
        let _ = event;
        Ok(())
    }
}

/// An `analyzer`: computes statistics and may serve HTTP routes.
pub trait Analyzer: Plugin {
    /// Runs an analysis on a JSON input; returns JSON.
    fn analyze(&mut self, input: &str) -> Result<String>;

    /// Handles an HTTP request. 404 by default.
    fn handle(&mut self, route: RouteKind, request: Request) -> Result<Response> {
        let _ = (route, request);
        Ok(Response::not_found())
    }
}

/// A `channel`: delivers notifications to an outside service.
pub trait Channel: Plugin {
    /// Delivers one notification.
    fn deliver(&mut self, notification: Notification) -> Result<()>;
}

/// An `ai-tool`: offers tools to the AI features.
pub trait AiTool: Plugin {
    /// The tools offered.
    fn describe(&self) -> Vec<ToolSpec>;

    /// Runs tool `name` with JSON arguments; returns JSON.
    fn invoke(&mut self, name: &str, arguments: &str) -> Result<String>;

    /// Handles an HTTP request. 404 by default.
    fn handle(&mut self, route: RouteKind, request: Request) -> Result<Response> {
        let _ = (route, request);
        Ok(Response::not_found())
    }
}

/// Describes one AI tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSpec {
    /// `[a-z0-9_]+`, unique in the plugin.
    pub name: String,
    /// What it does, for the model.
    pub description: String,
    /// JSON Schema of the arguments.
    pub input_schema: String,
}

/// An `exchange-adapter`: reads an exchange account. There is no order API.
pub trait ExchangeAdapter: Plugin {
    /// Fills since `since_ms`, oldest first, at most `limit`.
    fn fetch_fills(&mut self, account: &str, since_ms: i64, limit: u32) -> Result<Vec<Fill>>;
    /// Open positions.
    fn fetch_positions(&mut self, account: &str) -> Result<Vec<Position>>;
    /// Balances.
    fn fetch_balances(&mut self, account: &str) -> Result<Vec<Balance>>;
}

/// A balance in one asset.
#[derive(Debug, Clone, PartialEq)]
pub struct Balance {
    /// Asset symbol.
    pub asset: String,
    /// Total equity.
    pub total: f64,
    /// Available for new positions.
    pub available: f64,
}

/// A `rule-engine`: evaluates trading rules.
pub trait RuleEngine: Plugin {
    /// JSON Schema of accepted rule sets.
    fn schema(&self) -> String;
    /// Returns the broken rules.
    fn evaluate(&mut self, input: Evaluation) -> Result<Vec<Violation>>;
}

/// Input to [`RuleEngine::evaluate`].
#[derive(Debug, Clone)]
pub struct Evaluation {
    /// Account id.
    pub account: String,
    /// Now, Unix ms.
    pub now_ms: i64,
    /// The rule set (JSON).
    pub ruleset: String,
    /// Open positions.
    pub positions: Vec<Position>,
    /// Recently closed trades, newest first.
    pub recent: Vec<Trade>,
}

/// One broken rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// Rule id.
    pub rule_id: String,
    /// How bad.
    pub severity: Severity,
    /// For the owner.
    pub message: String,
    /// Trip or position key, if any.
    pub key: Option<String>,
}

/// Everything a plugin usually needs.
pub mod prelude {
    pub use crate::{
        clock, events, http, json, kv, llm, log, notify, sp_log, trades, vault, AiTool, Analyzer,
        Balance, Channel, Dir, Error, Evaluation, Event, ExchangeAdapter, Fill, Method,
        Notification, Plugin, PosSide, Position, Request, Response, Result, RouteKind, RuleEngine,
        Severity, Side, ToolSpec, Trade, TradeFilter, Violation,
    };
}

/// Glue between the generated bindings and the traits above. Not public API.
#[doc(hidden)]
pub mod __private {
    use super::*;
    pub use wit_bindgen;

    thread_local! {
        static INSTANCE: RefCell<Option<Box<dyn Any>>> = const { RefCell::new(None) };
    }

    /// `lifecycle.init`: parse the config and build the plugin.
    pub fn init<P: Plugin>(config: String) -> Result<()> {
        let cfg: P::Config = json::config(&config)?;
        let plugin = P::new(cfg)?;
        INSTANCE.with_borrow_mut(|slot| *slot = Some(Box::new(plugin)));
        Ok(())
    }

    /// Runs `f` on the plugin built by `init`.
    pub fn with<P: Plugin, R>(f: impl FnOnce(&mut P) -> Result<R>) -> Result<R> {
        INSTANCE.with_borrow_mut(
            |slot| match slot.as_mut().and_then(|b| b.downcast_mut::<P>()) {
                Some(p) => f(p),
                None => Err(Error::internal("plugin called before init")),
            },
        )
    }

    /// Maps a generated route kind (any world) to [`RouteKind`].
    pub fn route_kind(api: bool) -> RouteKind {
        if api {
            RouteKind::Api
        } else {
            RouteKind::Hook
        }
    }
}

// `__sealpilot_generate_world!`, generated by build.rs: runs
// `wit_bindgen::generate!` on the embedded WIT for one world, in the plugin
// crate. Generating exports there (and not here) keeps a component's
// component-type section down to the one world it targets.
include!(concat!(env!("OUT_DIR"), "/generate_world.rs"));

/// Implements `lifecycle` for the export type. Not public API.
#[doc(hidden)]
#[macro_export]
macro_rules! __sealpilot_lifecycle {
    ($ty:ty) => {
        impl __sealpilot_world::exports::sealpilot::plugin::lifecycle::Guest for __SealpilotExport {
            fn init(config: ::std::string::String) -> $crate::Result<()> {
                $crate::__private::init::<$ty>(config)
            }
            fn on_event(event: $crate::Event) -> $crate::Result<()> {
                $crate::__private::with::<$ty, _>(|p| $crate::Plugin::on_event(p, event))
            }
        }
    };
}

/// Implements `routes` for the export type. Not public API.
#[doc(hidden)]
#[macro_export]
macro_rules! __sealpilot_routes {
    ($ty:ty, $trait:path) => {
        impl __sealpilot_world::exports::sealpilot::plugin::routes::Guest for __SealpilotExport {
            fn handle(
                route: __sealpilot_world::exports::sealpilot::plugin::routes::RouteKind,
                request: $crate::Request,
            ) -> $crate::Result<$crate::Response> {
                use __sealpilot_world::exports::sealpilot::plugin::routes::RouteKind as K;
                let kind = $crate::__private::route_kind(::core::matches!(route, K::Api));
                $crate::__private::with::<$ty, _>(|p| <$ty as $trait>::handle(p, kind, request))
            }
        }
    };
}

/// Exports an [`Analyzer`]: `sealpilot_plugin::export_analyzer!(MyPlugin);`
/// once, at the crate root.
#[macro_export]
macro_rules! export_analyzer {
    ($ty:ty) => {
        #[doc(hidden)]
        #[allow(dead_code, unused_imports, clippy::all)]
        mod __sealpilot_world {
            $crate::__sealpilot_generate_world!("analyzer", {
                "sealpilot:plugin/types@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::types,
                "sealpilot:plugin/log@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::log,
                "sealpilot:plugin/clock@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::clock,
                "sealpilot:plugin/kv@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::kv,
                "sealpilot:plugin/trades@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::trades,
                "sealpilot:plugin/http@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::http,
                "sealpilot:plugin/llm@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::llm,
                "sealpilot:plugin/notify@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::notify,
                "sealpilot:plugin/events@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::events,
            });
        }
        #[doc(hidden)]
        struct __SealpilotExport;
        $crate::__sealpilot_lifecycle!($ty);
        $crate::__sealpilot_routes!($ty, $crate::Analyzer);
        impl __sealpilot_world::exports::sealpilot::plugin::analysis::Guest for __SealpilotExport {
            fn analyze(input: ::std::string::String) -> $crate::Result<::std::string::String> {
                $crate::__private::with::<$ty, _>(|p| $crate::Analyzer::analyze(p, &input))
            }
        }
        __sealpilot_world::export!(__SealpilotExport with_types_in __sealpilot_world);
    };
}

/// Exports a [`Channel`]: `sealpilot_plugin::export_channel!(MyPlugin);`
#[macro_export]
macro_rules! export_channel {
    ($ty:ty) => {
        #[doc(hidden)]
        #[allow(dead_code, unused_imports, clippy::all)]
        mod __sealpilot_world {
            $crate::__sealpilot_generate_world!("channel", {
                "sealpilot:plugin/types@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::types,
                "sealpilot:plugin/log@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::log,
                "sealpilot:plugin/clock@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::clock,
                "sealpilot:plugin/kv@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::kv,
                "sealpilot:plugin/http@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::http,
            });
        }
        #[doc(hidden)]
        struct __SealpilotExport;
        $crate::__sealpilot_lifecycle!($ty);
        impl __sealpilot_world::exports::sealpilot::plugin::delivery::Guest for __SealpilotExport {
            fn deliver(notification: $crate::Notification) -> $crate::Result<()> {
                $crate::__private::with::<$ty, _>(|p| $crate::Channel::deliver(p, notification))
            }
        }
        __sealpilot_world::export!(__SealpilotExport with_types_in __sealpilot_world);
    };
}

/// Exports an [`ExchangeAdapter`]:
/// `sealpilot_plugin::export_exchange_adapter!(MyPlugin);`
#[macro_export]
macro_rules! export_exchange_adapter {
    ($ty:ty) => {
        #[doc(hidden)]
        #[allow(dead_code, unused_imports, clippy::all)]
        mod __sealpilot_world {
            $crate::__sealpilot_generate_world!("exchange-adapter", {
                "sealpilot:plugin/types@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::types,
                "sealpilot:plugin/log@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::log,
                "sealpilot:plugin/clock@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::clock,
                "sealpilot:plugin/kv@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::kv,
                "sealpilot:plugin/http@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::http,
                "sealpilot:plugin/vault@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::vault,
                "sealpilot:plugin/events@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::events,
            });
        }
        #[doc(hidden)]
        struct __SealpilotExport;
        $crate::__sealpilot_lifecycle!($ty);
        impl __sealpilot_world::exports::sealpilot::plugin::exchange::Guest for __SealpilotExport {
            fn fetch_fills(
                account: ::std::string::String,
                since_ms: i64,
                limit: u32,
            ) -> $crate::Result<::std::vec::Vec<$crate::Fill>> {
                $crate::__private::with::<$ty, _>(|p| {
                    $crate::ExchangeAdapter::fetch_fills(p, &account, since_ms, limit)
                })
            }
            fn fetch_positions(
                account: ::std::string::String,
            ) -> $crate::Result<::std::vec::Vec<$crate::Position>> {
                $crate::__private::with::<$ty, _>(|p| {
                    $crate::ExchangeAdapter::fetch_positions(p, &account)
                })
            }
            fn fetch_balances(
                account: ::std::string::String,
            ) -> $crate::Result<
                ::std::vec::Vec<__sealpilot_world::exports::sealpilot::plugin::exchange::Balance>,
            > {
                let rows = $crate::__private::with::<$ty, _>(|p| {
                    $crate::ExchangeAdapter::fetch_balances(p, &account)
                })?;
                Ok(rows
                    .into_iter()
                    .map(|b| __sealpilot_world::exports::sealpilot::plugin::exchange::Balance {
                        asset: b.asset,
                        total: b.total,
                        available: b.available,
                    })
                    .collect())
            }
        }
        __sealpilot_world::export!(__SealpilotExport with_types_in __sealpilot_world);
    };
}

/// Exports a [`RuleEngine`]: `sealpilot_plugin::export_rule_engine!(MyPlugin);`
#[macro_export]
macro_rules! export_rule_engine {
    ($ty:ty) => {
        #[doc(hidden)]
        #[allow(dead_code, unused_imports, clippy::all)]
        mod __sealpilot_world {
            $crate::__sealpilot_generate_world!("rule-engine", {
                "sealpilot:plugin/types@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::types,
                "sealpilot:plugin/log@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::log,
                "sealpilot:plugin/clock@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::clock,
                "sealpilot:plugin/kv@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::kv,
                "sealpilot:plugin/trades@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::trades,
                "sealpilot:plugin/events@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::events,
            });
        }
        #[doc(hidden)]
        struct __SealpilotExport;
        $crate::__sealpilot_lifecycle!($ty);
        impl __sealpilot_world::exports::sealpilot::plugin::rules::Guest for __SealpilotExport {
            fn schema() -> ::std::string::String {
                $crate::__private::with::<$ty, _>(|p| Ok($crate::RuleEngine::schema(p)))
                    .unwrap_or_default()
            }
            fn evaluate(
                input: __sealpilot_world::exports::sealpilot::plugin::rules::Evaluation,
            ) -> $crate::Result<
                ::std::vec::Vec<__sealpilot_world::exports::sealpilot::plugin::rules::Violation>,
            > {
                let input = $crate::Evaluation {
                    account: input.account,
                    now_ms: input.now_ms,
                    ruleset: input.ruleset,
                    positions: input.positions,
                    recent: input.recent,
                };
                let rows = $crate::__private::with::<$ty, _>(|p| {
                    $crate::RuleEngine::evaluate(p, input)
                })?;
                Ok(rows
                    .into_iter()
                    .map(|v| __sealpilot_world::exports::sealpilot::plugin::rules::Violation {
                        rule_id: v.rule_id,
                        severity: v.severity,
                        message: v.message,
                        key: v.key,
                    })
                    .collect())
            }
        }
        __sealpilot_world::export!(__SealpilotExport with_types_in __sealpilot_world);
    };
}

/// Exports an [`AiTool`]: `sealpilot_plugin::export_ai_tool!(MyPlugin);`
#[macro_export]
macro_rules! export_ai_tool {
    ($ty:ty) => {
        #[doc(hidden)]
        #[allow(dead_code, unused_imports, clippy::all)]
        mod __sealpilot_world {
            $crate::__sealpilot_generate_world!("ai-tool", {
                "sealpilot:plugin/types@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::types,
                "sealpilot:plugin/log@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::log,
                "sealpilot:plugin/clock@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::clock,
                "sealpilot:plugin/kv@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::kv,
                "sealpilot:plugin/trades@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::trades,
                "sealpilot:plugin/http@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::http,
                "sealpilot:plugin/llm@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::llm,
                "sealpilot:plugin/events@0.1.0": ::sealpilot_plugin::wit::sealpilot::plugin::events,
            });
        }
        #[doc(hidden)]
        struct __SealpilotExport;
        $crate::__sealpilot_lifecycle!($ty);
        $crate::__sealpilot_routes!($ty, $crate::AiTool);
        impl __sealpilot_world::exports::sealpilot::plugin::tool::Guest for __SealpilotExport {
            fn describe(
            ) -> ::std::vec::Vec<__sealpilot_world::exports::sealpilot::plugin::tool::ToolSpec> {
                $crate::__private::with::<$ty, _>(|p| Ok($crate::AiTool::describe(p)))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|s| __sealpilot_world::exports::sealpilot::plugin::tool::ToolSpec {
                        name: s.name,
                        description: s.description,
                        input_schema: s.input_schema,
                    })
                    .collect()
            }
            fn invoke(
                name: ::std::string::String,
                arguments: ::std::string::String,
            ) -> $crate::Result<::std::string::String> {
                $crate::__private::with::<$ty, _>(|p| $crate::AiTool::invoke(p, &name, &arguments))
            }
        }
        __sealpilot_world::export!(__SealpilotExport with_types_in __sealpilot_world);
    };
}
