//! `plugin.toml`: types, parsing and validation, per RFC 0001 §4 (manifest) and
//! §5 (permissions).
//!
//! This module is self-contained on purpose: when `sealpilot-kernel` exports its
//! own manifest types, this file is replaced by a thin adapter over them and the
//! rest of `sp-plugin` keeps calling [`parse`], [`Manifest::validate`] and
//! [`Manifest::permissions`].

use crate::diag::Diagnostic;
use crate::license;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::LazyLock;

/// Kernel API majors this tool knows how to check.
pub const SUPPORTED_API_MAJORS: &[&str] = &["1"];

/// Id prefixes reserved for official plugins (RFC §4).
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

/// UI slots v1 (RFC §8).
pub const UI_SLOTS: &[&str] = &[
    "nav.page",
    "ai.tab",
    "dashboard.card",
    "trade.panel",
    "live.banner",
    "live.action",
    "live.position",
    "live.section",
    "settings.section",
    "plugins.detail.section",
    "plugins.detail.badge",
    "alert.action",
    // The trial page's sections (sealpilot.trial renders it; sealpilot.bench fills it). Added for P4.
    "trial.section",
    "accounts.exchange",
];

/// WASM worlds (RFC §10).
pub const WORLDS: &[&str] = &[
    "analyzer",
    "channel",
    "exchange-adapter",
    "rule-engine",
    "ai-tool",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventMode {
    Emit,
    Waterfall,
    Ask,
}

/// Events v1 (RFC §6): name, mode. All of them are emitted by the kernel or by
/// official plugins.
pub const KERNEL_EVENTS: &[(&str, EventMode)] = &[
    ("fill@1", EventMode::Emit),
    ("trade.opened@1", EventMode::Emit),
    ("trade.updated@1", EventMode::Emit),
    ("trade.closed@1", EventMode::Emit),
    ("rule.broken@1", EventMode::Emit),
    ("day.closed@1", EventMode::Emit),
    ("checkin.saved@1", EventMode::Emit),
    ("health.day@1", EventMode::Emit),
    ("note.saved@1", EventMode::Emit),
    ("plan.saved@1", EventMode::Emit),
    ("settings.changed@1", EventMode::Emit),
    ("alert.render@1", EventMode::Waterfall),
    ("llm.request@1", EventMode::Waterfall),
    ("trade.stop_price@1", EventMode::Ask),
];

static ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9]+(\.[a-z0-9-]+)+$").unwrap());
static EVENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_]*(\.[a-z0-9_]+)*@[1-9][0-9]*$").unwrap());
static SERVICE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_-]*(\.[a-z0-9_-]+)*$").unwrap());
static PROVIDED_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_-]*:[a-z0-9][a-z0-9_.-]*$").unwrap());
static HOST_LABEL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$").unwrap());
static FILTER_VALUE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.:-]{1,64}$").unwrap());

pub const MAX_ID_LEN: usize = 64;
pub const MAX_NAME_CHARS: usize = 48;
pub const MAX_DESCRIPTION_CHARS: usize = 600;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct I18n {
    pub zh: String,
    pub en: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Builtin,
    Wasm,
    Process,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DefaultState {
    #[default]
    Off,
    On,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inject {
    #[serde(default)]
    pub required: Vec<String>,
    #[serde(default)]
    pub optional: Vec<String>,
}

/// `llm = false` or `llm = { use = true, purpose = { zh, en } }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LlmPermission {
    Flag(bool),
    Table(LlmTable),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LlmTable {
    #[serde(rename = "use")]
    pub use_: bool,
    #[serde(default)]
    pub purpose: Option<I18n>,
}

impl Default for LlmPermission {
    fn default() -> Self {
        LlmPermission::Flag(false)
    }
}

impl LlmPermission {
    pub fn used(&self) -> bool {
        match self {
            LlmPermission::Flag(b) => *b,
            LlmPermission::Table(t) => t.use_,
        }
    }

    pub fn purpose(&self) -> Option<&I18n> {
        match self {
            LlmPermission::Flag(_) => None,
            LlmPermission::Table(t) => t.purpose.as_ref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    #[serde(default)]
    pub read: Vec<String>,
    #[serde(default)]
    pub write: Vec<String>,
    #[serde(default)]
    pub llm: LlmPermission,
    #[serde(default)]
    pub notify: bool,
    #[serde(default)]
    pub net: Vec<String>,
    #[serde(default)]
    pub secrets: Vec<String>,
    #[serde(default)]
    pub routes: Vec<String>,
    #[serde(default)]
    pub ui: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Events {
    #[serde(default)]
    pub listen: Vec<String>,
    #[serde(default)]
    pub emit: Vec<String>,
    #[serde(default)]
    pub waterfall: Vec<String>,
    #[serde(default)]
    pub answer: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provides {
    #[serde(default)]
    pub services: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Storage {
    /// Directory of `NNNN_name.sql` files, relative to the plugin root.
    #[serde(default = "default_migrations")]
    pub migrations: String,
}

fn default_migrations() -> String {
    "migrations".into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Client {
    pub entry: String,
    /// rpc methods the browser part may call at `/api/p/<id>/rpc/<method>`
    /// (the kernel's `[client] remote`). Needs `routes = ["api"]`.
    #[serde(default)]
    pub remote: Vec<String>,
    /// Always run the browser part in the sandboxed frame. Marketplace plugins
    /// are sandboxed anyway; accepted so manifests match the kernel's.
    #[serde(default)]
    pub sandbox: bool,
}

/// An rpc method name: `[A-Za-z0-9_.-]{1,64}`, one path segment (the kernel's
/// `valid_rpc_method`).
pub fn valid_rpc_method(m: &str) -> bool {
    !m.is_empty()
        && m.len() <= 64
        && m.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && m != "."
        && m != ".."
}

/// A parsed `plugin.toml`. Unknown keys are rejected so that typos such as
/// `[permission]` cannot silently drop a section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub name: I18n,
    pub description: I18n,
    pub version: String,
    pub api: String,
    pub kind: Kind,
    /// WASM world (`analyzer`, `channel`, …). Not in RFC §4; added by the WASM
    /// host so the installer knows the world before inspecting the component.
    #[serde(default)]
    pub world: Option<String>,
    #[serde(default)]
    pub default: DefaultState,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub inject: Inject,
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default)]
    pub events: Events,
    #[serde(default)]
    pub provides: Provides,
    #[serde(default)]
    pub storage: Option<Storage>,
    #[serde(default)]
    pub client: Option<Client>,
}

/// Which rules apply. Marketplace rules are the default; `official` lifts the
/// reserved-prefix and kind restrictions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Profile {
    pub official: bool,
}

// ---------------------------------------------------------------------------
// Permissions (§5): grammar `kind:object[{filter}]`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Low,
    Medium,
    High,
}

impl fmt::Display for Risk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Risk::Low => "low",
            Risk::Medium => "medium",
            Risk::High => "high",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PermKind {
    Read,
    Write,
    Secrets,
    Llm,
    Notify,
    Net,
    Route,
    Ui,
}

impl PermKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PermKind::Read => "read",
            PermKind::Write => "write",
            PermKind::Secrets => "secrets",
            PermKind::Llm => "llm",
            PermKind::Notify => "notify",
            PermKind::Net => "net",
            PermKind::Route => "route",
            PermKind::Ui => "ui",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "read" => PermKind::Read,
            "write" => PermKind::Write,
            "secrets" => PermKind::Secrets,
            "llm" => PermKind::Llm,
            "notify" => PermKind::Notify,
            "net" => PermKind::Net,
            "route" => PermKind::Route,
            "ui" => PermKind::Ui,
            _ => return None,
        })
    }
}

pub const READ_OBJECTS: &[&str] = &[
    "trades",
    "notes",
    "tags",
    "plans",
    "health",
    "checkins",
    "rules",
    "accounts",
    "accounts.labels",
];
pub const WRITE_OBJECTS: &[&str] = &["rules", "notes", "plans"];
pub const SECRET_OBJECTS: &[&str] = &["sign:exchange", "llm"];

/// One permission, e.g. `read:trades{accounts=[main]}`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Permission {
    pub kind: PermKind,
    pub object: String,
    /// Filter key → allowed values. Only `read:trades{accounts=[..]}` in v1.
    pub filter: BTreeMap<String, BTreeSet<String>>,
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.kind.as_str(), self.object)?;
        if !self.filter.is_empty() {
            let parts: Vec<String> = self
                .filter
                .iter()
                .map(|(k, v)| format!("{k}=[{}]", v.iter().cloned().collect::<Vec<_>>().join(",")))
                .collect();
            write!(f, "{{{}}}", parts.join(";"))?;
        }
        Ok(())
    }
}

impl Permission {
    /// `kind:object` without the filter: the identity used by permission diffs.
    pub fn key(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.object)
    }

    /// Risk label from the §5 table.
    pub fn risk(&self) -> Risk {
        match (self.kind, self.object.as_str()) {
            (PermKind::Read, "accounts.labels") => Risk::High,
            (PermKind::Read, _) => Risk::Medium,
            (PermKind::Write, "rules") => Risk::High,
            (PermKind::Write, _) => Risk::Medium,
            (PermKind::Secrets, _) => Risk::High,
            (PermKind::Llm, _) => Risk::Medium,
            (PermKind::Notify, _) => Risk::Low,
            (PermKind::Net, _) => Risk::High,
            (PermKind::Route, "hook") => Risk::High,
            (PermKind::Route, _) => Risk::Medium,
            (PermKind::Ui, _) => Risk::Low,
        }
    }

    /// One-line explanation from the §5 table, for consent screens and PR comments.
    pub fn grants(&self) -> String {
        match (self.kind, self.object.as_str()) {
            (PermKind::Read, "trades") => {
                "trips, fills, live positions (labels replaced unless read:accounts.labels)".into()
            }
            (PermKind::Read, "accounts") => "account list (labels replaced)".into(),
            (PermKind::Read, "accounts.labels") => "real account labels".into(),
            (PermKind::Read, obj) => format!("read journal and state data: {obj}"),
            (PermKind::Write, "rules") => {
                "propose rule changes (owner confirms; notified and revertible)".into()
            }
            (PermKind::Write, obj) => format!("write journal data: {obj}"),
            (PermKind::Secrets, "sign:exchange") => {
                "kernel signs requests with the exchange account key".into()
            }
            (PermKind::Secrets, "llm") => "gateway attaches the model provider key".into(),
            (PermKind::Secrets, obj) => format!("secret: {obj}"),
            (PermKind::Llm, _) => "model requests through the gateway (privacy filter on)".into(),
            (PermKind::Notify, _) => "push notifications to the owner (rate-limited)".into(),
            (PermKind::Net, host) => format!("https egress to {host}"),
            (PermKind::Route, "hook") => "public webhook endpoint (token, body cap, rate)".into(),
            (PermKind::Route, _) => "authenticated API under /api/p/<id>/".into(),
            (PermKind::Ui, slot) => format!("UI in slot {slot}"),
        }
    }
}

/// Parse the full form `kind:object[{filter}]`.
pub fn parse_permission(s: &str) -> Result<Permission, String> {
    let (kind, rest) = s
        .split_once(':')
        .ok_or_else(|| format!("`{s}`: expected kind:object"))?;
    let kind = PermKind::parse(kind).ok_or_else(|| format!("`{s}`: unknown kind `{kind}`"))?;
    parse_object(kind, rest).map_err(|e| format!("`{s}`: {e}"))
}

/// Parse the object part (what appears in the manifest lists) for a kind.
pub fn parse_object(kind: PermKind, s: &str) -> Result<Permission, String> {
    let (object, filter) = match s.find('{') {
        Some(i) => {
            let f = &s[i..];
            if !f.ends_with('}') {
                return Err("filter must end with `}`".into());
            }
            (&s[..i], parse_filter(&f[1..f.len() - 1])?)
        }
        None => (s, BTreeMap::new()),
    };
    let ok = match kind {
        PermKind::Read => READ_OBJECTS.contains(&object),
        PermKind::Write => WRITE_OBJECTS.contains(&object),
        PermKind::Secrets => SECRET_OBJECTS.contains(&object),
        PermKind::Llm => object == "use",
        PermKind::Notify => object == "send",
        PermKind::Net => {
            check_host(object)?;
            true
        }
        PermKind::Route => object == "api" || object == "hook",
        PermKind::Ui => UI_SLOTS.contains(&object),
    };
    if !ok {
        return Err(format!("unknown object `{object}` for `{}`", kind.as_str()));
    }
    for key in filter.keys() {
        let allowed = matches!(
            (kind, object, key.as_str()),
            (PermKind::Read, "trades", "accounts")
        );
        if !allowed {
            return Err(format!(
                "filter `{key}` is not defined for {}:{object}",
                kind.as_str()
            ));
        }
    }
    Ok(Permission {
        kind,
        object: object.to_string(),
        filter,
    })
}

fn parse_filter(s: &str) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let mut out = BTreeMap::new();
    for clause in s.split(';').map(str::trim).filter(|c| !c.is_empty()) {
        let (k, v) = clause
            .split_once('=')
            .ok_or_else(|| format!("filter clause `{clause}`: expected key=[values]"))?;
        let k = k.trim();
        let v = v.trim();
        let values: BTreeSet<String> = if let Some(inner) = v.strip_prefix('[') {
            let inner = inner
                .strip_suffix(']')
                .ok_or_else(|| format!("filter `{k}`: missing `]`"))?;
            inner
                .split(',')
                .map(|x| x.trim().trim_matches('"').to_string())
                .filter(|x| !x.is_empty())
                .collect()
        } else {
            [v.trim_matches('"').to_string()].into_iter().collect()
        };
        if values.is_empty() {
            return Err(format!("filter `{k}` has no values"));
        }
        for x in &values {
            if !FILTER_VALUE_RE.is_match(x) {
                return Err(format!(
                    "filter value `{x}` has characters outside [A-Za-z0-9_.:-]"
                ));
            }
        }
        if out.insert(k.to_string(), values).is_some() {
            return Err(format!("filter `{k}` given twice"));
        }
    }
    if out.is_empty() {
        return Err("empty filter `{}`".into());
    }
    Ok(out)
}

/// `net:<host>`: a public DNS name. No scheme, port, path, wildcard or IP literal;
/// loopback and private names are refused (the kernel also refuses private IPs
/// after DNS, this is the static half).
pub fn check_host(h: &str) -> Result<(), String> {
    if h.is_empty() || h.len() > 253 {
        return Err("host must be 1..=253 characters".into());
    }
    if h.contains("://") || h.contains('/') || h.contains(':') || h.contains('@') {
        return Err(format!(
            "`{h}` must be a bare host name (no scheme, port or path)"
        ));
    }
    if h.contains('*') {
        return Err(format!("`{h}`: wildcards are not allowed; list each host"));
    }
    if h != h.to_ascii_lowercase() {
        return Err(format!("`{h}` must be lower case"));
    }
    if h.parse::<std::net::IpAddr>().is_ok()
        || h.trim_matches(['[', ']'])
            .parse::<std::net::Ipv6Addr>()
            .is_ok()
    {
        return Err(format!("`{h}`: IP literals are not allowed"));
    }
    let labels: Vec<&str> = h.split('.').collect();
    if labels.len() < 2 {
        return Err(format!("`{h}` must be a fully qualified name"));
    }
    for l in &labels {
        if !HOST_LABEL_RE.is_match(l) {
            return Err(format!("`{h}`: invalid label `{l}`"));
        }
    }
    let tld = labels.last().unwrap();
    if tld.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("`{h}`: numeric top-level label"));
    }
    const PRIVATE: &[&str] = &[
        "localhost",
        "local",
        "internal",
        "lan",
        "home",
        "corp",
        "intranet",
        "private",
        "test",
        "invalid",
        "example",
        "onion",
    ];
    if PRIVATE.contains(tld) || h.ends_with(".home.arpa") || h.ends_with(".in-addr.arpa") {
        return Err(format!("`{h}`: private or reserved name"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ParseError {
    pub message: String,
    pub line: Option<usize>,
}

pub fn parse(text: &str) -> Result<Manifest, ParseError> {
    toml::from_str::<Manifest>(text).map_err(|e| ParseError {
        message: e.message().to_string(),
        line: e.span().map(|s| line_of_offset(text, s.start)),
    })
}

pub fn line_of_offset(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].matches('\n').count() + 1
}

/// Best-effort line of the first occurrence of `needle` (for diagnostics).
pub fn find_line(text: &str, needle: &str) -> Option<usize> {
    text.find(needle).map(|o| line_of_offset(text, o))
}

/// Table prefix owned by a plugin: `p_<id>__` with `.` and `-` mapped to `_`.
///
/// The RFC text says `p_<id>_`; the kernel (`sealpilot_kernel::table_prefix`)
/// uses a double underscore, and so does this tool. With a single underscore
/// `acme.x` (`p_acme_x_`) would own every table of `acme.x-y` (`p_acme_x_y_`).
pub fn table_prefix(id: &str) -> String {
    format!("p_{}__", id.replace(['.', '-'], "_"))
}

pub fn is_reserved(id: &str) -> bool {
    RESERVED_PREFIXES.iter().any(|p| id.starts_with(p))
}

pub fn check_id(id: &str, profile: Profile) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    if id.len() > MAX_ID_LEN {
        d.push(Diagnostic::error(
            "manifest/id-grammar",
            format!("id is longer than {MAX_ID_LEN} characters"),
        ));
    }
    if !ID_RE.is_match(id) {
        d.push(Diagnostic::error(
            "manifest/id-grammar",
            format!("id `{id}` does not match [a-z0-9]+(\\.[a-z0-9-]+)+"),
        ));
    } else if id
        .split('.')
        .any(|l| l.starts_with('-') || l.ends_with('-') || l.contains("--"))
    {
        d.push(Diagnostic::error(
            "manifest/id-grammar",
            format!("id `{id}`: a label may not start or end with `-` or contain `--`"),
        ));
    }
    if !profile.official && is_reserved(id) {
        d.push(Diagnostic::error(
            "manifest/reserved-prefix",
            format!(
                "id `{id}` uses a prefix reserved for official plugins ({})",
                RESERVED_PREFIXES.join(" ")
            ),
        ));
    }
    d
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

impl Manifest {
    /// Every permission the manifest asks for, normalised to `kind:object{filter}`.
    /// Grammar errors are reported by [`Manifest::validate`]; invalid entries are
    /// skipped here.
    pub fn permissions(&self) -> BTreeSet<Permission> {
        self.permission_results()
            .into_iter()
            .filter_map(|(_, r)| r.ok())
            .collect()
    }

    fn permission_results(&self) -> Vec<(String, Result<Permission, String>)> {
        let p = &self.permissions;
        let mut out = Vec::new();
        let mut list = |kind: PermKind, field: &str, items: &[String]| {
            for s in items {
                out.push((format!("permissions.{field}: {s}"), parse_object(kind, s)));
            }
        };
        list(PermKind::Read, "read", &p.read);
        list(PermKind::Write, "write", &p.write);
        list(PermKind::Net, "net", &p.net);
        list(PermKind::Secrets, "secrets", &p.secrets);
        list(PermKind::Route, "routes", &p.routes);
        list(PermKind::Ui, "ui", &p.ui);
        if p.llm.used() {
            out.push(("permissions.llm".into(), parse_object(PermKind::Llm, "use")));
        }
        if p.notify {
            out.push((
                "permissions.notify".into(),
                parse_object(PermKind::Notify, "send"),
            ));
        }
        out
    }

    /// Highest risk across all permissions (low when none).
    pub fn risk(&self) -> Risk {
        self.permissions()
            .iter()
            .map(Permission::risk)
            .max()
            .unwrap_or(Risk::Low)
    }

    pub fn table_prefix(&self) -> String {
        table_prefix(&self.id)
    }

    /// Check the manifest against RFC §4/§5. `text` is the original TOML, used
    /// only to attach line numbers.
    pub fn validate(&self, text: &str, profile: Profile) -> Vec<Diagnostic> {
        let mut d = Vec::new();
        let line = |needle: &str| find_line(text, needle);
        let at = |diag: Diagnostic, needle: &str| {
            let l = line(needle);
            Diagnostic { line: l, ..diag }
        };

        for x in check_id(&self.id, profile) {
            d.push(at(x, "id"));
        }

        // name / description
        for (field, v, max) in [
            ("name", &self.name, MAX_NAME_CHARS),
            ("description", &self.description, MAX_DESCRIPTION_CHARS),
        ] {
            for (lang, s) in [("zh", &v.zh), ("en", &v.en)] {
                let n = s.trim().chars().count();
                if n == 0 {
                    d.push(at(
                        Diagnostic::error("manifest/i18n", format!("{field}.{lang} is empty")),
                        field,
                    ));
                } else if n > max {
                    d.push(at(
                        Diagnostic::error(
                            "manifest/i18n",
                            format!("{field}.{lang} is longer than {max} characters"),
                        ),
                        field,
                    ));
                }
                if s.chars().any(|c| c.is_control() && c != '\n')
                    || s.chars().any(is_bidi_or_invisible)
                {
                    d.push(at(
                        Diagnostic::error(
                            "manifest/i18n",
                            format!(
                                "{field}.{lang} contains control, bidi or invisible characters"
                            ),
                        ),
                        field,
                    ));
                }
            }
        }
        if !profile.official {
            d.extend(
                impersonation(&self.name, &self.description)
                    .into_iter()
                    .map(|x| at(x, "name")),
            );
        }

        // version / api
        if semver::Version::parse(&self.version).is_err() {
            d.push(at(
                Diagnostic::error(
                    "manifest/version",
                    format!("version `{}` is not semver (x.y.z)", self.version),
                ),
                "version",
            ));
        }
        if !SUPPORTED_API_MAJORS.contains(&self.api.as_str()) {
            d.push(at(
                Diagnostic::error(
                    "manifest/api",
                    format!(
                        "api `{}` is not a supported kernel API major ({})",
                        self.api,
                        SUPPORTED_API_MAJORS.join(", ")
                    ),
                ),
                "api",
            ));
        }

        // world
        match (&self.world, self.kind) {
            (Some(w), Kind::Wasm) if !WORLDS.contains(&w.as_str()) => d.push(at(
                Diagnostic::error(
                    "manifest/world",
                    format!("world `{w}` is not one of {}", WORLDS.join(", ")),
                ),
                "world",
            )),
            (Some(_), Kind::Wasm) => {}
            (Some(_), _) => d.push(at(
                Diagnostic::error("manifest/world", "world is only for kind = \"wasm\""),
                "world",
            )),
            (None, Kind::Wasm) => d.push(Diagnostic::warning(
                "manifest/world",
                format!(
                    "set world = one of {}; CI checks it against the component",
                    WORLDS.join(", ")
                ),
            )),
            (None, _) => {}
        }

        // kind / default / license / repository
        if !profile.official {
            if self.kind != Kind::Wasm {
                d.push(at(
                    Diagnostic::error(
                        "manifest/kind",
                        "only WASM plugins (kind = \"wasm\") are listed in the marketplace",
                    ),
                    "kind",
                ));
            }
            if self.default == DefaultState::On {
                d.push(at(
                    Diagnostic::warning(
                        "manifest/default-on",
                        "marketplace plugins start disabled; default = \"on\" is ignored",
                    ),
                    "default",
                ));
            }
        }
        match &self.license {
            None if !profile.official => d.push(Diagnostic::error(
                "manifest/license",
                "license is required for the marketplace (an OSI-approved SPDX id)",
            )),
            None => {}
            Some(l) => {
                if let Err(e) = license::check_expression(l) {
                    d.push(at(Diagnostic::error("manifest/license", e), "license"));
                }
            }
        }
        match &self.repository {
            None if !profile.official => d.push(Diagnostic::error(
                "manifest/repository",
                "repository is required for the marketplace",
            )),
            None => {}
            Some(r) => {
                if let Err(e) = check_repository_url(r) {
                    d.push(at(
                        Diagnostic::error("manifest/repository", e),
                        "repository",
                    ));
                }
            }
        }

        // inject
        for s in self.inject.required.iter().chain(&self.inject.optional) {
            if !SERVICE_RE.is_match(s) {
                d.push(at(
                    Diagnostic::error(
                        "manifest/inject",
                        format!("service name `{s}` is malformed"),
                    ),
                    s,
                ));
            }
        }
        if let Some(s) = self
            .inject
            .required
            .iter()
            .find(|s| self.inject.optional.contains(s))
        {
            d.push(at(
                Diagnostic::warning(
                    "manifest/inject",
                    format!("service `{s}` is both required and optional"),
                ),
                s,
            ));
        }

        // permissions
        let mut seen = BTreeSet::new();
        for (what, r) in self.permission_results() {
            match r {
                Err(e) => d.push(at(
                    Diagnostic::error("permissions/grammar", format!("{what}: {e}")),
                    what.rsplit(": ").next().unwrap_or(""),
                )),
                Ok(p) => {
                    if !seen.insert(p.key()) {
                        d.push(Diagnostic::warning(
                            "permissions/duplicate",
                            format!("{} is listed more than once", p.key()),
                        ));
                    }
                }
            }
        }
        let perms = self.permissions();
        let has = |k: &str| perms.iter().any(|p| p.key() == k);
        if let LlmPermission::Table(t) = &self.permissions.llm {
            if t.use_ {
                match &t.purpose {
                    Some(p) if !p.zh.trim().is_empty() && !p.en.trim().is_empty() => {}
                    _ => d.push(at(
                        Diagnostic::error(
                            "permissions/llm-purpose",
                            "llm.use = true needs purpose = { zh, en }; it is shown at consent",
                        ),
                        "llm",
                    )),
                }
            }
        }
        if has("secrets:llm") && !self.provides.services.iter().any(|s| s.starts_with("llm:")) {
            d.push(at(
                Diagnostic::error(
                    "permissions/secrets-llm",
                    "secrets:llm is for model provider plugins only (provides.services must include llm:<name>)",
                ),
                "secrets",
            ));
        }
        if !self.permissions.read.is_empty()
            && perms.iter().any(|p| p.key() == "read:accounts.labels")
            && !has("read:trades")
            && !has("read:accounts")
        {
            d.push(Diagnostic::warning(
                "permissions/unused",
                "read:accounts.labels without read:trades or read:accounts has no effect",
            ));
        }
        if has("route:hook") && !has("route:api") {
            // fine, but uncommon; nothing to report
        }
        if !self.permissions.ui.is_empty() && self.client.is_none() {
            d.push(at(
                Diagnostic::warning(
                    "permissions/ui",
                    "ui slots are requested but there is no [client]",
                ),
                "ui",
            ));
        }
        if self.client.is_some() && self.permissions.ui.is_empty() {
            d.push(at(
                Diagnostic::warning(
                    "permissions/ui",
                    "[client] is present but no ui slots are requested",
                ),
                "[client]",
            ));
        }

        // events
        let ev = &self.events;
        for (field, list) in [
            ("listen", &ev.listen),
            ("emit", &ev.emit),
            ("waterfall", &ev.waterfall),
            ("answer", &ev.answer),
        ] {
            for e in list {
                if !EVENT_RE.is_match(e) {
                    d.push(at(
                        Diagnostic::error(
                            "events/grammar",
                            format!("events.{field}: `{e}` must look like name@<major>"),
                        ),
                        e,
                    ));
                    continue;
                }
                let known = KERNEL_EVENTS.iter().find(|(n, _)| n == e).map(|(_, m)| *m);
                let want = match field {
                    "listen" | "emit" => EventMode::Emit,
                    "waterfall" => EventMode::Waterfall,
                    _ => EventMode::Ask,
                };
                if let Some(mode) = known {
                    if mode != want {
                        d.push(at(
                            Diagnostic::error(
                                "events/mode",
                                format!("events.{field}: `{e}` is a {mode:?} event, not {want:?}"),
                            ),
                            e,
                        ));
                    }
                }
                if !profile.official {
                    match field {
                        "emit" if known.is_some() => d.push(at(
                            Diagnostic::error(
                                "events/spoof",
                                format!("events.emit: `{e}` is a kernel event; third-party plugins cannot emit it"),
                            ),
                            e,
                        )),
                        "emit" if !e.starts_with(&format!("{}.", self.id)) => d.push(at(
                            Diagnostic::warning(
                                "events/namespace",
                                format!("events.emit: `{e}` should be namespaced as `{}.<name>@N`", self.id),
                            ),
                            e,
                        )),
                        "waterfall" if e == "llm.request@1" => d.push(at(
                            Diagnostic::error(
                                "events/llm-request",
                                "llm.request@1 waterfall sees every model request; official plugins only",
                            ),
                            e,
                        )),
                        "listen" if known.is_none() => d.push(at(
                            Diagnostic::warning(
                                "events/unknown",
                                format!("events.listen: `{e}` is not a v1 kernel event"),
                            ),
                            e,
                        )),
                        _ => {}
                    }
                }
            }
        }

        // provides
        for s in &self.provides.services {
            if !PROVIDED_RE.is_match(s) {
                d.push(at(
                    Diagnostic::error(
                        "manifest/provides",
                        format!("provides.services: `{s}` must look like kind:name"),
                    ),
                    s,
                ));
            }
        }

        // paths
        if let Some(s) = &self.storage {
            if let Err(e) = check_rel_path(&s.migrations) {
                d.push(at(
                    Diagnostic::error("manifest/path", format!("storage.migrations: {e}")),
                    "migrations",
                ));
            }
        }
        if let Some(c) = &self.client {
            if let Err(e) = check_rel_path(&c.entry) {
                d.push(at(
                    Diagnostic::error("manifest/path", format!("client.entry: {e}")),
                    "entry",
                ));
            }
            let mut seen = BTreeSet::new();
            for m in &c.remote {
                if !valid_rpc_method(m) {
                    d.push(at(
                        Diagnostic::error(
                            "manifest/rpc",
                            format!("client.remote: `{m}` is not a method name ([A-Za-z0-9_.-], 1 to 64)"),
                        ),
                        "remote",
                    ));
                } else if !seen.insert(m.as_str()) {
                    d.push(at(
                        Diagnostic::error(
                            "manifest/rpc",
                            format!("client.remote: `{m}` is listed twice"),
                        ),
                        "remote",
                    ));
                }
            }
            if !c.remote.is_empty() && !self.permissions.routes.iter().any(|r| r == "api") {
                d.push(at(
                    Diagnostic::error(
                        "manifest/rpc",
                        "client.remote needs routes = [\"api\"]: rpc methods are served under /api/p/<id>/",
                    ),
                    "remote",
                ));
            }
        }

        d.into_iter().map(|x| x.in_file("plugin.toml")).collect()
    }
}

fn is_bidi_or_invisible(c: char) -> bool {
    matches!(c,
        '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{2069}' | '\u{feff}' | '\u{00ad}')
}

/// Names that read as the official app or an exchange. The official-app terms are
/// errors; exchange names are warnings for the human reviewer (a plugin *for* an
/// exchange may legitimately name it).
pub fn impersonation(name: &I18n, description: &I18n) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    let name_all = format!("{} {}", name.zh, name.en).to_lowercase();
    let squashed: String = name_all.chars().filter(|c| c.is_alphanumeric()).collect();
    for term in ["sealpilot", "official", "官方", "海豹"] {
        if squashed.contains(term) {
            d.push(Diagnostic::error(
                "manifest/impersonation",
                format!("the name contains `{term}`, which reads as the official app"),
            ));
        }
    }
    const EXCHANGES: &[&str] = &[
        "binance",
        "okx",
        "bybit",
        "bitget",
        "hyperliquid",
        "coinbase",
        "kraken",
        "tastytrade",
        "kucoin",
        "gate.io",
        "gateio",
        "htx",
        "huobi",
        "mexc",
        "deribit",
        "bitmex",
        "dydx",
        "币安",
        "欧易",
    ];
    let all = format!("{name_all} {} {}", description.zh, description.en).to_lowercase();
    for ex in EXCHANGES {
        if all.contains(ex) {
            d.push(Diagnostic::warning(
                "manifest/exchange-name",
                format!("mentions `{ex}`: reviewers must check it does not pose as the exchange"),
            ));
            break;
        }
    }
    d
}

pub fn check_repository_url(r: &str) -> Result<(), String> {
    let rest = r
        .strip_prefix("https://")
        .ok_or_else(|| format!("repository `{r}` must be an https URL"))?;
    let host = rest.split('/').next().unwrap_or("");
    check_host(host).map_err(|e| format!("repository host: {e}"))?;
    if rest.chars().any(|c| c.is_whitespace() || c.is_control())
        || rest.contains('?')
        || rest.contains('#')
    {
        return Err(format!("repository `{r}` must be a plain URL"));
    }
    if rest.split('/').filter(|s| !s.is_empty()).count() < 3 {
        return Err(format!(
            "repository `{r}` must point at a repository (host/owner/name)"
        ));
    }
    Ok(())
}

/// Relative path inside the plugin: no absolute paths, `..`, backslashes or
/// non-ASCII (to keep packed paths unambiguous on every OS).
pub fn check_rel_path(p: &str) -> Result<(), String> {
    if p.is_empty() {
        return Err("empty path".into());
    }
    if p.starts_with('/') || p.contains('\\') || p.contains(':') {
        return Err(format!("`{p}` must be a relative path with `/` separators"));
    }
    if p.split('/').any(|s| s == ".." || s == "." || s.is_empty()) {
        return Err(format!(
            "`{p}` must not contain `.`, `..` or empty segments"
        ));
    }
    if !p
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
    {
        return Err(format!("`{p}` may only use [A-Za-z0-9._-/]"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_round_trip() {
        let p = parse_permission("read:trades{accounts=[b,a]}").unwrap();
        assert_eq!(p.to_string(), "read:trades{accounts=[a,b]}");
        assert_eq!(p.risk(), Risk::Medium);
        assert_eq!(
            parse_permission("secrets:sign:exchange").unwrap().risk(),
            Risk::High
        );
        assert!(parse_permission("trade:place").is_err());
        assert!(parse_permission("read:notes{accounts=[a]}").is_err());
    }

    #[test]
    fn hosts() {
        assert!(check_host("api.example.org").is_ok());
        for bad in [
            "localhost",
            "10.0.0.1",
            "*.example.org",
            "https://a.org",
            "a.org:443",
            "nas.local",
            "x",
            "API.org",
            "::1",
        ] {
            assert!(check_host(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn prefix() {
        assert_eq!(table_prefix("acme.heat-map"), "p_acme_heat_map__");
    }
}
