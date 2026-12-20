//! `plugin.toml` (RFC §4).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::KernelError;
use crate::permissions::{Grants, Permission, RouteKind};

/// The kernel API major this kernel implements.
pub const KERNEL_API_MAJOR: u32 = 1;

/// Service kinds whose bare `[provides]` entry covers only names in the provider's own namespace
/// (`<plugin id>:<rest>`): many plugins provide them side by side, and the kernel fans out to all of them.
pub const NAMESPACED_KINDS: &[&str] = &["notify"];

/// Id prefixes only official plugins may use.
pub const RESERVED_PREFIXES: &[&str] = &[
    "sealpilot.",
    "exchange.",
    "llm.",
    "notify.",
    "rules.",
    "ai.",
    "journal.",
    "kernel.",
    "health.",
    "mcp.",
    "sync.",
    "trial.",
    "bench.",
    "import.",
    "export.",
];

/// How far a plugin is trusted. Built-in Rust plugins are official.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Trust {
    Developer,
    Reviewed,
    Official,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginKind {
    Builtin,
    Wasm,
    Process,
}

/// Text in several languages, keyed by language code (`zh`, `en`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Localized(pub BTreeMap<String, String>);

impl Localized {
    /// The text in `lang`, falling back to English, then to any language.
    pub fn get(&self, lang: &str) -> &str {
        self.0
            .get(lang)
            .or_else(|| self.0.get("en"))
            .or_else(|| self.0.values().next())
            .map(String::as_str)
            .unwrap_or("")
    }
}

impl<'de> Deserialize<'de> for Localized {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Plain(String),
            Map(BTreeMap<String, String>),
        }
        Ok(match Raw::deserialize(d)? {
            Raw::Plain(s) => Localized(BTreeMap::from([("en".to_string(), s)])),
            Raw::Map(m) => Localized(m),
        })
    }
}

/// `name@version` of an event.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct EventRef {
    pub name: String,
    pub version: u32,
}

impl EventRef {
    pub fn parse(s: &str) -> Result<EventRef, KernelError> {
        let bad = || KernelError::InvalidManifest(format!("event `{s}`: expected name@version"));
        let (name, v) = s.split_once('@').ok_or_else(bad)?;
        let version: u32 = v.parse().map_err(|_| bad())?;
        if version == 0
            || !valid_dotted(name, |c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'
            })
        {
            return Err(bad());
        }
        Ok(EventRef {
            name: name.to_string(),
            version,
        })
    }

    pub fn matches(&self, name: &str, version: u32) -> bool {
        self.name == name && self.version == version
    }
}

impl std::fmt::Display for EventRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}@{}", self.name, self.version)
    }
}

/// `[inject]`: service kinds the plugin uses.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Inject {
    /// Activation waits until each of these has a provider.
    pub required: Vec<String>,
    pub optional: Vec<String>,
}

impl Inject {
    pub fn allows(&self, kind: &str) -> bool {
        self.required
            .iter()
            .chain(&self.optional)
            .any(|k| k == kind)
    }
}

/// `[events]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct EventDecls {
    pub listen: Vec<EventRef>,
    pub emit: Vec<EventRef>,
    pub waterfall: Vec<EventRef>,
    pub answer: Vec<EventRef>,
}

/// One `[provides] services` entry: `kind:name`, or `kind` for any name (for [`NAMESPACED_KINDS`], any name in
/// the plugin's own namespace: `<plugin id>:<anything>`, e.g. `notify.telegram:3` for `notify.telegram`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServiceDecl {
    pub kind: String,
    pub name: Option<String>,
}

/// `[secrets]`: the fields of the sealed JSON in this plugin's adopted rows (a `notify.<kind>` plugin's
/// `channels` rows). `fields` are secret: the plugin only ever gets a `SecretRef` and the kernel attaches the
/// value. `public` the plugin may read in plain text (owner-typed data such as a chat id). Any other field is
/// refused. The kernel validates the names, keeps the two lists apart, and refuses a public field whose name
/// looks like a credential.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SecretFields {
    pub fields: Vec<String>,
    pub public: Vec<String>,
}

/// Name parts a public field may not have: they say the value is a credential.
const SECRET_WORDS: &[&str] = &[
    "token",
    "password",
    "passwd",
    "secret",
    "key",
    "webhook",
    "url",
    "auth",
    "cookie",
    "session",
    "credential",
    "private",
];

fn valid_field_name(f: &str) -> bool {
    let b = f.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

/// LLM use as declared, with the purpose shown at consent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LlmDecl {
    pub use_llm: bool,
    pub purpose: Localized,
}

/// A parsed and validated `plugin.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Manifest {
    pub id: String,
    pub name: Localized,
    pub description: Localized,
    pub version: String,
    pub api: u32,
    pub kind: PluginKind,
    pub default_on: bool,
    pub license: Option<String>,
    pub repository: Option<String>,
    pub inject: Inject,
    pub grants: Grants,
    pub llm: LlmDecl,
    pub events: EventDecls,
    pub provides: Vec<ServiceDecl>,
    pub migrations: Option<String>,
    /// Existing app tables this plugin takes over in place (`[storage] adopt`). Official plugins only; the
    /// kernel records the claim in its ownership map and lets the plugin's SQL read and write them (no DDL).
    pub adopt: Vec<String>,
    /// `[secrets]`: which fields of the plugin's adopted rows are secret and which are public.
    pub secret_fields: Option<SecretFields>,
    /// The WIT world of a WASM plugin (`world = "analyzer"`).
    pub world: Option<String>,
    pub client_entry: Option<String>,
    /// `[client] remote`: the rpc methods the browser part may call at `/api/p/<id>/rpc/<method>`.
    pub client_remote: Vec<String>,
    /// `[client] sandbox = true`: always run the browser part in the sandboxed iframe.
    pub client_sandbox: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    id: String,
    name: Localized,
    #[serde(default)]
    description: Localized,
    version: String,
    api: RawApi,
    #[serde(default = "default_kind")]
    kind: PluginKind,
    #[serde(default)]
    default: RawDefault,
    license: Option<String>,
    repository: Option<String>,
    #[serde(default)]
    inject: RawInject,
    #[serde(default)]
    permissions: RawPermissions,
    #[serde(default)]
    events: RawEvents,
    #[serde(default)]
    provides: RawProvides,
    storage: Option<RawStorage>,
    secrets: Option<RawSecrets>,
    client: Option<RawClient>,
    world: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSecrets {
    fields: Vec<String>,
    #[serde(default)]
    public: Vec<String>,
}

fn default_kind() -> PluginKind {
    PluginKind::Builtin
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawApi {
    Int(i64),
    Str(String),
}

#[derive(Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
enum RawDefault {
    #[default]
    Off,
    On,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct RawInject {
    required: Vec<String>,
    optional: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct RawPermissions {
    read: Vec<String>,
    write: Vec<String>,
    llm: RawLlm,
    notify: bool,
    net: Vec<String>,
    secrets: Vec<String>,
    routes: Vec<String>,
    ui: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawLlm {
    Flag(bool),
    Table {
        #[serde(rename = "use", default)]
        use_llm: bool,
        #[serde(default)]
        purpose: Localized,
    },
}

impl Default for RawLlm {
    fn default() -> Self {
        RawLlm::Flag(false)
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct RawEvents {
    listen: Vec<String>,
    emit: Vec<String>,
    waterfall: Vec<String>,
    answer: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct RawProvides {
    services: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStorage {
    #[serde(default)]
    migrations: Option<String>,
    #[serde(default)]
    adopt: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawClient {
    entry: Option<String>,
    #[serde(default)]
    remote: Vec<String>,
    #[serde(default)]
    sandbox: bool,
}

/// WIT worlds a WASM plugin may target.
pub const WASM_WORLDS: &[&str] = &[
    "analyzer",
    "channel",
    "exchange-adapter",
    "rule-engine",
    "ai-tool",
];

/// An rpc method name: `[A-Za-z0-9_.-]{1,64}`, so it is one path segment.
pub fn valid_rpc_method(m: &str) -> bool {
    !m.is_empty()
        && m.len() <= 64
        && m.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && m != "."
        && m != ".."
}

/// A table another part of the app created, adoptable by an official plugin: a plain lower-case SQL name that
/// is not the kernel's, not a plugin namespace, and not SQLite's or sqlx's own.
pub fn valid_adopted_table(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 64
        && t.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && t.starts_with(|c: char| c.is_ascii_lowercase())
        && !t.starts_with("kernel_")
        && !t.starts_with("p_")
        && !t.starts_with("sqlite_")
        && !t.starts_with("_sqlx")
        && !t.contains("__")
}

fn valid_dotted(s: &str, ok: impl Fn(char) -> bool) -> bool {
    !s.is_empty()
        && s.split('.')
            .all(|seg| !seg.is_empty() && seg.chars().all(&ok))
}

/// Id grammar `[a-z0-9]+(\.[a-z0-9-]+)+`, tightened so that a segment starts and ends with a letter or digit
/// and has no `--`. That keeps the table prefix (`p_<id>__`) unambiguous.
pub fn validate_id(id: &str) -> Result<(), KernelError> {
    let bad = |why: &str| KernelError::InvalidManifest(format!("id `{id}`: {why}"));
    if id.len() > 64 {
        return Err(bad("longer than 64 characters"));
    }
    let segs: Vec<&str> = id.split('.').collect();
    if segs.len() < 2 {
        return Err(bad("needs at least two dot-separated segments"));
    }
    if !segs[0]
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        || segs[0].is_empty()
    {
        return Err(bad("the first segment is [a-z0-9]+"));
    }
    for seg in &segs[1..] {
        let ok = !seg.is_empty()
            && seg
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && !seg.starts_with('-')
            && !seg.ends_with('-')
            && !seg.contains("--");
        if !ok {
            return Err(bad(
                "segments are [a-z0-9-]+, not starting or ending with -",
            ));
        }
    }
    Ok(())
}

/// The table prefix of a plugin: `p_` + id with `.` and `-` as `_` + `__`.
///
/// The double underscore ends the prefix. Ids never produce `__`, so no plugin's prefix is a prefix of another's
/// (`acme.foo` → `p_acme_foo__`, `acme.foo.bar` → `p_acme_foo_bar__`). Two ids that map to the same prefix
/// (`a.b-c`, `a.b.c`) cannot both be registered.
pub fn table_prefix(id: &str) -> String {
    format!("p_{}__", id.replace(['.', '-'], "_"))
}

fn validate_version(v: &str) -> Result<(), KernelError> {
    let core = v.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()))
    {
        return Err(KernelError::InvalidManifest(format!(
            "version `{v}` is not semver"
        )));
    }
    Ok(())
}

fn validate_service_kind(k: &str) -> Result<(), KernelError> {
    if valid_dotted(k, |c| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'
    }) {
        Ok(())
    } else {
        Err(KernelError::InvalidManifest(format!("service kind `{k}`")))
    }
}

impl Manifest {
    /// Parses and validates a `plugin.toml`.
    pub fn parse(src: &str) -> Result<Manifest, KernelError> {
        let raw: RawManifest =
            toml::from_str(src).map_err(|e| KernelError::InvalidManifest(e.to_string()))?;
        validate_id(&raw.id)?;
        validate_version(&raw.version)?;
        let api = match raw.api {
            RawApi::Int(i) if i > 0 => i as u32,
            RawApi::Str(s) => s
                .split('.')
                .next()
                .and_then(|m| m.parse::<u32>().ok())
                .ok_or_else(|| KernelError::InvalidManifest(format!("api `{s}`")))?,
            RawApi::Int(i) => return Err(KernelError::InvalidManifest(format!("api `{i}`"))),
        };
        if api != KERNEL_API_MAJOR {
            return Err(KernelError::InvalidManifest(format!(
                "api major {api} is not supported (this kernel implements {KERNEL_API_MAJOR})"
            )));
        }
        if raw.name.0.is_empty() {
            return Err(KernelError::InvalidManifest("name is empty".into()));
        }
        if let Some(lic) = &raw.license {
            if lic.trim().is_empty() {
                return Err(KernelError::InvalidManifest("license is empty".into()));
            }
        }

        let p = raw.permissions;
        let mut perms: Vec<String> = Vec::new();
        perms.extend(p.read.iter().map(|o| format!("read:{o}")));
        perms.extend(p.write.iter().map(|o| format!("write:{o}")));
        perms.extend(p.secrets.iter().map(|o| format!("secrets:{o}")));
        perms.extend(p.net.iter().map(|o| format!("net:{o}")));
        perms.extend(p.routes.iter().map(|o| format!("route:{o}")));
        perms.extend(p.ui.iter().map(|o| format!("ui:{o}")));
        let llm = match p.llm {
            RawLlm::Flag(b) => LlmDecl {
                use_llm: b,
                purpose: Localized::default(),
            },
            RawLlm::Table { use_llm, purpose } => LlmDecl { use_llm, purpose },
        };
        if llm.use_llm {
            perms.push("llm:use".into());
        }
        if p.notify {
            perms.push("notify:send".into());
        }
        let grants = Grants::parse(&perms)?;

        let inject = Inject {
            required: raw.inject.required,
            optional: raw.inject.optional,
        };
        for k in inject.required.iter().chain(&inject.optional) {
            validate_service_kind(k)?;
        }

        let parse_refs = |list: Vec<String>| {
            list.iter()
                .map(|s| EventRef::parse(s))
                .collect::<Result<Vec<_>, _>>()
        };
        let events = EventDecls {
            listen: parse_refs(raw.events.listen)?,
            emit: parse_refs(raw.events.emit)?,
            waterfall: parse_refs(raw.events.waterfall)?,
            answer: parse_refs(raw.events.answer)?,
        };

        let mut provides = Vec::new();
        for s in raw.provides.services {
            let (kind, name) = match s.split_once(':') {
                Some((k, n)) => (k.to_string(), Some(n.to_string())),
                None => (s.clone(), None),
            };
            validate_service_kind(&kind)?;
            if let Some(n) = &name {
                if n.is_empty() || n.len() > 64 {
                    return Err(KernelError::InvalidManifest(format!("service `{s}`")));
                }
            }
            provides.push(ServiceDecl { kind, name });
        }

        if let Some(st) = &raw.storage {
            if let Some(m) = &st.migrations {
                if m.contains("..") || m.starts_with('/') {
                    return Err(KernelError::InvalidManifest(
                        "storage.migrations must be a relative path".into(),
                    ));
                }
            }
            for t in &st.adopt {
                if crate::adopt::rule(t).is_some() {
                    // Shared app tables are adopted row by row (see `adopt.rs`), never as SQL.
                    crate::adopt::check_claim(&raw.id, t)
                        .map_err(|e| KernelError::InvalidManifest(format!("storage.adopt: {e}")))?;
                } else if !valid_adopted_table(t) {
                    return Err(KernelError::InvalidManifest(format!(
                        "storage.adopt: `{t}` cannot be adopted"
                    )));
                }
            }
        }
        let by_kind = raw
            .storage
            .as_ref()
            .is_some_and(|st| st.adopt.iter().any(|t| crate::adopt::by_kind(t)));
        let secret_fields =
            match raw.secrets {
                None if by_kind => return Err(KernelError::InvalidManifest(
                    "storage.adopt: rows adopted field by field need [secrets] fields (and public)"
                        .into(),
                )),
                None => None,
                Some(_) if !by_kind => {
                    return Err(KernelError::InvalidManifest(
                        "[secrets] is for plugins that adopt rows field by field (channels)".into(),
                    ))
                }
                Some(s) => {
                    if s.fields.is_empty() {
                        return Err(KernelError::InvalidManifest(
                            "secrets.fields: name at least one secret field".into(),
                        ));
                    }
                    let mut seen = std::collections::BTreeSet::new();
                    for f in s.fields.iter().chain(&s.public) {
                        if !valid_field_name(f) {
                            return Err(KernelError::InvalidManifest(format!(
                                "secrets: bad field name `{f}`"
                            )));
                        }
                        if !seen.insert(f.as_str()) {
                            return Err(KernelError::InvalidManifest(format!(
                                "secrets: `{f}` is listed twice"
                            )));
                        }
                    }
                    if let Some(f) = s
                        .public
                        .iter()
                        .find(|f| SECRET_WORDS.iter().any(|w| f.split('_').any(|p| p == *w)))
                    {
                        return Err(KernelError::InvalidManifest(format!(
                        "secrets.public: `{f}` looks like a credential; list it in secrets.fields"
                    )));
                    }
                    Some(SecretFields {
                        fields: s.fields,
                        public: s.public,
                    })
                }
            };
        if let Some(w) = &raw.world {
            if raw.kind != PluginKind::Wasm {
                return Err(KernelError::InvalidManifest(
                    "world is for WASM plugins only".into(),
                ));
            }
            if !WASM_WORLDS.contains(&w.as_str()) {
                return Err(KernelError::InvalidManifest(format!("unknown world `{w}`")));
            }
        }
        if let Some(c) = &raw.client {
            for m in &c.remote {
                if !valid_rpc_method(m) {
                    return Err(KernelError::InvalidManifest(format!(
                        "client.remote: bad method name `{m}`"
                    )));
                }
            }
            if let Some(e) = &c.entry {
                if e.contains("..") || e.starts_with('/') {
                    return Err(KernelError::InvalidManifest(
                        "client.entry must be a relative path".into(),
                    ));
                }
            }
        }
        let (client_entry, client_remote, client_sandbox) = match raw.client {
            Some(c) => (c.entry, c.remote, c.sandbox),
            None => (None, Vec::new(), false),
        };
        let (migrations, adopt) = match raw.storage {
            Some(s) => (s.migrations, s.adopt),
            None => (None, Vec::new()),
        };

        Ok(Manifest {
            id: raw.id,
            name: raw.name,
            description: raw.description,
            version: raw.version,
            api,
            kind: raw.kind,
            default_on: raw.default == RawDefault::On,
            license: raw.license,
            repository: raw.repository,
            inject,
            grants,
            llm,
            events,
            provides,
            migrations,
            adopt,
            secret_fields,
            world: raw.world,
            client_entry,
            client_remote,
            client_sandbox,
        })
    }

    /// Checks the rules that depend on who ships the plugin: reserved prefixes are for official plugins, and
    /// only official plugins may be built in.
    pub fn check_trust(&self, trust: Trust) -> Result<(), KernelError> {
        // `write:trades` is for the official history sync and file import only, whoever else asks.
        let writes_trades = self
            .grants
            .iter()
            .any(|p| matches!(p, crate::Permission::Write { object } if object == "trades"));
        if writes_trades
            && (trust != Trust::Official
                || !crate::trade_write::TRADE_WRITERS.contains(&self.id.as_str()))
        {
            return Err(KernelError::InvalidManifest(format!(
                "`write:trades` is reserved for the official history sync and file import, not `{}`",
                self.id
            )));
        }
        if trust != Trust::Official {
            if let Some(p) = RESERVED_PREFIXES.iter().find(|p| self.id.starts_with(*p)) {
                return Err(KernelError::InvalidManifest(format!(
                    "id `{}` uses the reserved prefix `{p}`, which is for official plugins",
                    self.id
                )));
            }
            if self.kind == PluginKind::Builtin {
                return Err(KernelError::InvalidManifest(
                    "only official plugins are built in".into(),
                ));
            }
            if !self.adopt.is_empty() {
                return Err(KernelError::InvalidManifest(
                    "only official plugins may adopt app tables".into(),
                ));
            }
        }
        Ok(())
    }

    /// Leaks the manifest to get the `&'static` reference [`crate::Plugin::manifest`] returns. For plugins
    /// created at run time (tests, WASM and process hosts); built-ins use [`crate::manifest!`].
    pub fn leak(self) -> &'static Manifest {
        Box::leak(Box::new(self))
    }

    /// The table prefix of this plugin.
    pub fn table_prefix(&self) -> String {
        table_prefix(&self.id)
    }

    pub fn listens(&self, name: &str, version: u32) -> bool {
        self.events.listen.iter().any(|e| e.matches(name, version))
    }
    pub fn emits(&self, name: &str, version: u32) -> bool {
        self.events.emit.iter().any(|e| e.matches(name, version))
    }
    pub fn joins_waterfall(&self, name: &str, version: u32) -> bool {
        self.events
            .waterfall
            .iter()
            .any(|e| e.matches(name, version))
    }
    pub fn answers(&self, name: &str, version: u32) -> bool {
        self.events.answer.iter().any(|e| e.matches(name, version))
    }

    /// May the plugin provide service `kind` under `name`? An entry with a name allows that name only. A bare
    /// `kind` allows any name, except for the kinds in [`NAMESPACED_KINDS`]: there it allows only names in the
    /// plugin's own namespace, `<id>:<rest>` with a non-empty rest. So `services = ["notify"]` on
    /// `notify.telegram` covers `notify.telegram:<row>` and never another channel's name, the app's own `app`
    /// channel, or the default provider.
    pub fn may_provide(&self, kind: &str, name: &str) -> bool {
        self.provides.iter().any(|d| {
            d.kind == kind
                && match d.name.as_deref() {
                    Some(n) => n == name,
                    None if NAMESPACED_KINDS.contains(&kind) => name
                        .strip_prefix(self.id.as_str())
                        .and_then(|r| r.strip_prefix(':'))
                        .is_some_and(|r| !r.is_empty()),
                    None => true,
                }
        })
    }

    pub fn may_route(&self, kind: RouteKind) -> bool {
        self.grants.has(&Permission::Route { route: kind })
    }

    /// Is `method` listed in `[client] remote`?
    pub fn has_remote(&self, method: &str) -> bool {
        self.client_remote.iter().any(|m| m == method)
    }
}

/// Embeds and parses a `plugin.toml` at the given path, relative to the plugin crate's `Cargo.toml`.
///
/// ```ignore
/// fn manifest(&self) -> &'static Manifest { sealpilot_kernel::manifest!("plugin.toml") }
/// ```
///
/// The file is embedded with `include_str!`, so a missing file fails the build. Parsing happens once, on first
/// use; an invalid manifest panics there, and the kernel turns that panic into a registration error. Add
/// `sealpilot_kernel::assert_manifest!("plugin.toml");` to a plugin crate to check it in `cargo test`.
#[macro_export]
macro_rules! manifest {
    ($path:literal) => {{
        static MANIFEST: ::std::sync::LazyLock<$crate::Manifest> =
            ::std::sync::LazyLock::new(|| {
                match $crate::Manifest::parse(include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/",
                    $path
                ))) {
                    Ok(m) => m,
                    Err(e) => panic!("{}: {}", $path, e),
                }
            });
        &*MANIFEST
    }};
}

/// Emits a unit test that parses the plugin's manifest.
#[macro_export]
macro_rules! assert_manifest {
    ($path:literal) => {
        #[test]
        fn plugin_manifest_is_valid() {
            let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $path));
            if let Err(e) = $crate::Manifest::parse(src) {
                panic!("{}: {}", $path, e);
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"
id = "ai.mind"
name = { zh = "心态", en = "State of mind" }
description = { zh = "…", en = "…" }
version = "1.3.0"
api = "1"
kind = "builtin"
default = "off"
license = "MIT"
repository = "https://github.com/example/example"

[inject]
required = ["trades", "llm"]
optional = ["health"]

[permissions]
read   = ["trades", "tags", "notes", "health"]
write  = []
llm    = { use = true, purpose = { zh = "…", en = "…" } }
notify = false
net    = []
secrets = []
routes = ["api"]
ui     = ["ai.tab", "live.banner", "settings.section"]

[events]
listen = ["trade.closed@1", "day.closed@1"]
emit   = ["checkin.saved@1"]
waterfall = []
answer = []

[provides]
services = ["notify:telegram"]

[storage]
migrations = "migrations"

[client]
entry = "client/index.tsx"
"#;

    #[test]
    fn parses_the_rfc_example() {
        let m = Manifest::parse(FULL).unwrap();
        assert_eq!(m.id, "ai.mind");
        assert_eq!(m.name.get("zh"), "心态");
        assert_eq!(m.name.get("fr"), "State of mind");
        assert_eq!(m.api, 1);
        assert!(!m.default_on);
        assert!(m.grants.has(&Permission::LlmUse));
        assert!(!m.grants.has(&Permission::NotifySend));
        assert!(m.grants.allows_read("health", None));
        assert!(m.may_route(RouteKind::Api));
        assert!(!m.may_route(RouteKind::Hook));
        assert!(m.listens("trade.closed", 1));
        assert!(!m.listens("trade.closed", 2));
        assert!(m.emits("checkin.saved", 1));
        assert!(m.may_provide("notify", "telegram"));
        assert!(!m.may_provide("notify", "email"));
        // A bare kind covers the plugin's own namespace only.
        let t = Manifest::parse(&with(
            "notify.telegram",
            "[provides]\nservices = [\"notify\"]",
        ))
        .unwrap();
        assert!(t.may_provide("notify", "notify.telegram:3"));
        assert!(t.may_provide("notify", "notify.telegram:a:b"));
        for bad in [
            "notify.telegram",
            "notify.telegram:",
            "notify.email:3",
            "notify.telegramx:3",
            "app",
            "default",
            "telegram",
        ] {
            assert!(!t.may_provide("notify", bad), "{bad}");
        }
        assert!(!t.may_provide("llm", "notify.telegram:3"));
        assert!(m.inject.allows("health"));
        assert_eq!(m.table_prefix(), "p_ai_mind__");
        assert_eq!(m.migrations.as_deref(), Some("migrations"));
        assert_eq!(m.client_entry.as_deref(), Some("client/index.tsx"));
        assert!(m.client_remote.is_empty());
        m.check_trust(Trust::Official).unwrap();
        assert!(m.check_trust(Trust::Reviewed).is_err());
    }

    fn with(id: &str, extra: &str) -> String {
        format!(
            "id = \"{id}\"\nname = \"x\"\nversion = \"0.1.0\"\napi = 1\nkind = \"wasm\"\n{extra}"
        )
    }

    #[test]
    fn id_grammar() {
        for ok in ["acme.heatmap", "a1.b-c", "x.y.z", "acme.my-plugin.v2"] {
            Manifest::parse(&with(ok, "")).unwrap_or_else(|e| panic!("{ok}: {e}"));
        }
        for bad in [
            "acme",
            "Acme.x",
            "acme.",
            ".x",
            "acme..x",
            "acme.-x",
            "acme.x-",
            "acme.a--b",
            "ac-me.x",
            "a_b.c",
        ] {
            assert!(Manifest::parse(&with(bad, "")).is_err(), "{bad}");
        }
    }

    #[test]
    fn reserved_prefixes_need_official_trust() {
        for id in [
            "sealpilot.x",
            "exchange.x",
            "llm.x",
            "notify.x",
            "rules.x",
            "ai.x",
            "journal.x",
            "kernel.x",
        ] {
            let m = Manifest::parse(&with(id, "")).unwrap();
            assert!(m.check_trust(Trust::Reviewed).is_err(), "{id}");
            m.check_trust(Trust::Official).unwrap();
        }
        let m = Manifest::parse(&with("acme.x", "")).unwrap();
        m.check_trust(Trust::Developer).unwrap();
    }

    #[test]
    fn secret_fields_come_from_the_manifest() {
        let ch = |id: &str, extra: &str| {
            Manifest::parse(&with(
                id,
                &format!("[storage]\nadopt = [\"channels\"]\n{extra}"),
            ))
        };
        let m = ch(
            "notify.ntfy",
            "[secrets]\nfields = [\"access_token\"]\npublic = [\"topic\", \"server_host\"]",
        )
        .unwrap();
        let s = m.secret_fields.unwrap();
        assert_eq!(s.fields, ["access_token"]);
        assert_eq!(s.public, ["topic", "server_host"]);
        // A field-by-field adoption must say which fields are secret.
        assert!(ch("notify.ntfy", "").is_err());
        assert!(ch("notify.ntfy", "[secrets]\nfields = []").is_err());
        // Bad names, duplicates, a field in both lists, credential-looking public fields.
        for bad in [
            "fields = [\"Token\"]",
            "fields = [\"a.b\"]",
            "fields = [\"t\", \"t\"]",
            "fields = [\"t\"]\npublic = [\"t\"]",
            "fields = [\"t\"]\npublic = [\"bot_token\"]",
            "fields = [\"t\"]\npublic = [\"webhook_url\"]",
            "fields = [\"t\"]\npublic = [\"api_key\"]",
            "fields = [\"t\"]\nother = [\"x\"]",
        ] {
            assert!(
                ch("notify.ntfy", &format!("[secrets]\n{bad}")).is_err(),
                "{bad}"
            );
        }
        // Only for row-by-kind adoptions, and only by notify.<kind>.
        assert!(Manifest::parse(&with("notify.x", "[secrets]\nfields = [\"t\"]")).is_err());
        assert!(ch("acme.x", "[secrets]\nfields = [\"t\"]").is_err());
        assert!(ch("notify.a.b", "[secrets]\nfields = [\"t\"]").is_err());
    }

    #[test]
    fn api_major() {
        let src = with("acme.x", "").replace("api = 1", "api = \"2\"");
        assert!(Manifest::parse(&src).is_err());
        let src = with("acme.x", "").replace("api = 1", "api = \"1.4\"");
        assert_eq!(Manifest::parse(&src).unwrap().api, 1);
    }

    #[test]
    fn rejects_unknown_and_bad_fields() {
        assert!(Manifest::parse(&with("acme.x", "colour = \"red\"")).is_err());
        assert!(Manifest::parse(&with("acme.x", "[permissions]\nread = [\"secrets\"]")).is_err());
        assert!(Manifest::parse(&with("acme.x", "[permissions]\ntrade = [\"place\"]")).is_err());
        assert!(Manifest::parse(&with("acme.x", "[permissions]\nnet = [\"10.0.0.1\"]")).is_err());
        assert!(Manifest::parse(&with("acme.x", "[events]\nlisten = [\"fill\"]")).is_err());
        assert!(Manifest::parse(&with("acme.x", "[storage]\nmigrations = \"../x\"")).is_err());
        assert!(Manifest::parse(&with("acme.x", "").replace("0.1.0", "1.0")).is_err());
    }

    #[test]
    fn client_world_and_adopt() {
        let m = Manifest::parse(&with(
            "acme.x",
            "world = \"analyzer\"\n[client]\nremote = [\"byHour\", \"a.b-c_d\"]\nsandbox = true",
        ))
        .unwrap();
        assert_eq!(m.world.as_deref(), Some("analyzer"));
        assert!(m.has_remote("byHour") && !m.has_remote("other"));
        assert!(m.client_sandbox);
        assert!(m.client_entry.is_none());
        assert!(Manifest::parse(&with("acme.x", "world = \"nope\"")).is_err());
        assert!(Manifest::parse(&with("acme.x", "[client]\nremote = [\"a/b\"]")).is_err());
        assert!(Manifest::parse(&with("acme.x", "[client]\nremote = [\"..\"]")).is_err());
        let adopt = |t: &str| {
            Manifest::parse(&format!(
                "id = \"health.x\"\nname = \"x\"\nversion = \"0.1.0\"\napi = 1\n[storage]\nadopt = [\"{t}\"]"
            ))
        };
        let m = adopt("health_days").unwrap();
        assert_eq!(m.adopt, vec!["health_days".to_string()]);
        m.check_trust(Trust::Official).unwrap();
        for bad in [
            "kernel_kv",
            "p_a__t",
            "sqlite_master",
            "_sqlx_migrations",
            "Health",
            "a b",
            "",
        ] {
            assert!(adopt(bad).is_err(), "{bad}");
        }
        let wasm =
            Manifest::parse(&with("acme.x", "[storage]\nadopt = [\"health_days\"]")).unwrap();
        assert!(wasm.check_trust(Trust::Developer).is_err());
    }

    #[test]
    fn prefixes_never_nest() {
        let a = table_prefix("acme.foo");
        let b = table_prefix("acme.foo.bar");
        let c = table_prefix("acme.foo-bar");
        assert!(!b.starts_with(&a));
        assert_eq!(b, c, "equal prefixes are refused at registration");
    }
}
