//! Signed `.spx` packages: install, upgrade, rollback, uninstall, and the marketplace index (RFC 0001, section 12).
//!
//! # Install
//!
//! 1. **Stage**: an uploaded package (with its `.minisig`), or one fetched from the marketplace index, goes through
//!    [`sp_plugin::verify::verify_package`], the same code the marketplace CI runs (`sp-plugin verify`, `lint`,
//!    `inspect`): size caps, the minisign signature against the trusted keys *before* the zip is parsed, the
//!    canonical zip and `MANIFEST.sha256`, the signed id and version, the revocation list, the manifest lint and
//!    the component's import allowlist. A marketplace package must also match the index entry's sha256, id and
//!    version, and its build-provenance attestation must verify ([`super::attest`]). Nothing is written to disk;
//!    the verified package waits in memory under a one-time token, with the consent payload: every permission and
//!    its risk, and for an upgrade the permission diff ([`sp_plugin::diff`]).
//! 2. **Confirm**: the owner's consent must name every permission that needs it: all of them for a new install,
//!    the added and widened ones (and `llm:use` when its purpose text changed) for an upgrade. Otherwise the
//!    install is refused.
//! 3. **Commit**: the package and the unpacked files go to `<data dir>/plugins/installed/<id>/<version>/`
//!    (written under a temporary name and renamed), the plugin is registered with the kernel (its migrations run
//!    under its table namespace when it starts), `plugins.lock` is rewritten atomically, and the plugin is enabled
//!    only if the owner asked for it.
//!
//! # Trust
//!
//! The signer decides the tier: the marketplace key compiled in from `keys/marketplace.pub` gives `reviewed`
//! (`official` for an id under a reserved prefix), and a key the owner added in settings gives `developer`
//! (shown as such, but it does not need developer mode). A package signed by neither is refused.
//!
//! # Upgrades and rollback
//!
//! An upgrade replaces the running version (its data stays) and keeps the version before it on disk, so one
//! click goes back. Only those two versions are kept. A rollback re-verifies the old package first.
//!
//! Migrations the newer version applied and the older one does not have are undone with their down scripts
//! (`NNNN_name.down.sql`, kept by the kernel when each migration was applied), newest first, in one
//! transaction, before the older version starts ([`sealpilot_kernel::Kernel::revert_migrations`]). If any of
//! them has no down script, the rollback dialog says so ([`rollback_plan`]) and the rollback goes ahead only
//! when the owner confirms keeping the newer tables (`keep_newer_tables`); nothing is undone then.
//!
//! The package cap is the marketplace CI's (16 MiB, [`spx::MAX_SPX_BYTES`]).
//!
//! # Marketplace
//!
//! `index.json` and `revoked.json` (each with a `.minisig`) are fetched from the index URL only when the owner
//! opens the Market tab or checks for updates; nothing else is sent. The index URL is [`DEFAULT_INDEX_URL`] (the
//! official marketplace) until the owner sets another one or turns the market off ([`INDEX_URL_OFF`]). While the
//! official marketplace is not reachable (its repository is private for now), the Market tab says it is not
//! public yet instead of showing a fetch error. A revocation signed by the
//! marketplace key applies to every package; one signed by an owner-added key only to packages that key signed.
//! A revoked installed plugin is stopped, blocked from starting, marked in `plugins.lock`, and the owner is told
//! through the notification channels ([`sealpilot_kernel::Kernel::notify_owner`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use async_trait::async_trait;
use sealpilot_kernel::{Manifest, Trust};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sp_plugin::diff::{Change, PermDiff};
use sp_plugin::index::{Index, IndexEntry, Revoked};
use sp_plugin::sign::PublicKey;
use sp_plugin::spx::{self, Files};
use sp_plugin::verify::{self, Expect, Refused, SignedBy, TrustedKey, Verified};

use super::attest::{self, Attestation};
use crate::AppState;

/// The marketplace public key(s), one minisign key per line (comment lines are skipped): key id
/// `5E5DD20719F7F641`, whose secret half is only in the marketplace repository's signing environment; see
/// `market/keys/README.md`.
pub const OFFICIAL_KEYS: &str = include_str!("../../keys/marketplace.pub");

pub const LOCK_FILE: &str = "plugins.lock";
const LOCK_SCHEMA: u32 = 1;
const PACKAGE: &str = "package.spx";
const PACKAGE_SIG: &str = "package.spx.minisig";

const TRUSTED_KEYS_SETTING: &str = "plugins_trusted_keys";
const INDEX_URL_SETTING: &str = "plugins_index_url";

/// The official marketplace: the directory that holds its signed `index.json` and `revoked.json`, committed to the
/// root of `main` of `beyond009/sealpilot-plugins` by its release workflow. Used while the owner has not set an
/// index URL.
pub const DEFAULT_INDEX_URL: &str =
    "https://raw.githubusercontent.com/beyond009/sealpilot-plugins/main/";
/// Stored in the index URL setting when the owner turns the market off (clears the field), so that the default
/// does not come back.
pub const INDEX_URL_OFF: &str = "off";
const REVOKED_SETTING: &str = "plugins_revoked_cache";

/// Size caps for what is fetched.
const MAX_INDEX_BYTES: usize = 4 << 20;
const MAX_SIG_BYTES: usize = 4 << 10;
const MAX_ATTESTATION_BYTES: usize = 1 << 20;
/// Staged packages wait this long for consent, and at most this many at once.
const STAGE_TTL: Duration = Duration::from_secs(15 * 60);
const MAX_STAGED: usize = 4;
/// A market install uses the index fetched within this time, or fetches it again.
const INDEX_FRESH: Duration = Duration::from_secs(30 * 60);

// ---- fetching ----------------------------------------------------------------------------------------------

/// Gets a URL's body, at most `max` bytes. Tests replace it.
#[async_trait]
pub trait Fetcher: Send + Sync {
    async fn get(&self, url: &str, max: usize) -> anyhow::Result<Vec<u8>>;
}

/// HTTPS only (plain HTTP to the loopback interface is allowed, for a local index), no cookies, a timeout, and
/// the body cut off at the cap.
pub struct HttpFetcher {
    client: reqwest::Client,
}

impl Default for HttpFetcher {
    fn default() -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::custom(|a| {
                if a.previous().len() >= 5 || !allowed_url(a.url()) {
                    a.stop()
                } else {
                    a.follow()
                }
            }))
            .user_agent("SealPilot")
            .build()
            .unwrap_or_default();
        HttpFetcher { client }
    }
}

fn allowed_url(u: &reqwest::Url) -> bool {
    match u.scheme() {
        "https" => true,
        "http" => {
            matches!(u.host(), Some(url::Host::Domain("localhost")))
                || matches!(u.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
                || matches!(u.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback())
        }
        _ => false,
    }
}

#[async_trait]
impl Fetcher for HttpFetcher {
    async fn get(&self, url: &str, max: usize) -> anyhow::Result<Vec<u8>> {
        let u = reqwest::Url::parse(url).with_context(|| format!("bad URL {url}"))?;
        anyhow::ensure!(allowed_url(&u), "only https URLs are fetched: {url}");
        let mut res = self.client.get(u).send().await?.error_for_status()?;
        if res.content_length().is_some_and(|n| n as usize > max) {
            anyhow::bail!("{url} is larger than {max} bytes");
        }
        let mut out = Vec::new();
        while let Some(chunk) = res.chunk().await? {
            out.extend_from_slice(&chunk);
            if out.len() > max {
                anyhow::bail!("{url} is larger than {max} bytes");
            }
        }
        Ok(out)
    }
}

// ---- plugins.lock -----------------------------------------------------------------------------------------

/// `plugins.lock`: what is installed, from which package, signed by whom, and what the owner consented to.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LockFile {
    pub schema: u32,
    pub plugins: Vec<Locked>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Locked {
    pub id: String,
    pub version: String,
    /// sha256 of the `.spx`.
    pub sha256: String,
    pub signer: String,
    pub signer_key_id: String,
    /// Signed by the marketplace key.
    pub official_key: bool,
    /// `official`, `reviewed` or `developer`.
    pub trust: String,
    /// RFC 3339.
    pub installed_at: String,
    /// `upload` or `market`.
    pub source: String,
    /// The permissions the owner consented to for this version.
    #[serde(default)]
    pub consented: Vec<String>,
    #[serde(default = "Attestation::none")]
    pub attestation: Attestation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked: Option<RevokedMark>,
    /// The version installed before this one, kept for rollback (without its own `previous`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Box<Locked>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RevokedMark {
    pub reason: String,
    pub revoked_at: String,
    /// When this install noticed it.
    pub noticed_at: String,
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn trust_name(t: Trust) -> &'static str {
    match t {
        Trust::Official => "official",
        Trust::Reviewed => "reviewed",
        Trust::Developer => "developer",
    }
}

/// The tier a signer gives a package.
pub fn trust_for(signed: &SignedBy, id: &str) -> Trust {
    match (signed.official, sp_plugin::manifest::is_reserved(id)) {
        (true, true) => Trust::Official,
        (true, false) => Trust::Reviewed,
        (false, _) => Trust::Developer,
    }
}

/// Parses public keys, one per line; comment and empty lines are skipped.
pub fn parse_keys(text: &str, name: &str, official: bool) -> anyhow::Result<Vec<TrustedKey>> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with("untrusted comment:") {
            continue;
        }
        let key = PublicKey::from_minisign(line)?;
        out.push(TrustedKey {
            name: name.into(),
            key,
            official,
        });
    }
    Ok(out)
}

/// An owner-added signing key, as kept in settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnerKey {
    pub name: String,
    /// The minisign public key (its base64 line).
    pub key: String,
    pub added_at: String,
}

// ---- staged packages ----------------------------------------------------------------------------------------

struct Staged {
    verified: Verified,
    bytes: Vec<u8>,
    sig: String,
    source: &'static str,
    attestation: Attestation,
    trust: Trust,
    /// Permissions the confirm must name.
    consent_required: Vec<String>,
    all_permissions: Vec<String>,
    at: Instant,
}

/// A refused install: shown to the owner with the reason, never as a server error.
#[derive(Debug)]
pub enum InstallError {
    Refused(Refused),
    /// Something else that stops the install, with a stable code for the page.
    Stop {
        code: &'static str,
        message: String,
        details: Value,
    },
    Internal(anyhow::Error),
}

impl InstallError {
    fn stop(code: &'static str, message: impl Into<String>) -> InstallError {
        InstallError::Stop {
            code,
            message: message.into(),
            details: Value::Null,
        }
    }
}

impl From<anyhow::Error> for InstallError {
    fn from(e: anyhow::Error) -> Self {
        InstallError::Internal(e)
    }
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InstallError::Refused(r) => write!(f, "{r}"),
            InstallError::Stop { message, .. } => f.write_str(message),
            InstallError::Internal(e) => write!(f, "{e:#}"),
        }
    }
}

/// The last verified market check.
#[derive(Clone)]
struct MarketCheck {
    url: String,
    index: Index,
    at: Instant,
}

/// The verified revocation list in force, with its signer.
#[derive(Clone)]
struct RevokedList {
    list: Revoked,
    signer: SignedBy,
}

/// Installer state, kept in [`super::Plug`].
pub struct Installer {
    /// `<data dir>/plugins`.
    pub dir: PathBuf,
    /// Plugins that must not start: revoked packages. Checked by the WASM plugin's `apply`.
    pub blocked: Arc<RwLock<HashSet<String>>>,
    /// The marketplace keys. From [`OFFICIAL_KEYS`]; tests replace them.
    pub official: RwLock<Vec<TrustedKey>>,
    pub fetcher: RwLock<Arc<dyn Fetcher>>,
    staged: Mutex<HashMap<String, Staged>>,
    market: Mutex<Option<MarketCheck>>,
    revoked: Mutex<Option<RevokedList>>,
    /// Installed packages that did not load at start, with the reason.
    problems: Mutex<BTreeMap<String, String>>,
    /// One install, upgrade, rollback or uninstall at a time.
    ops: tokio::sync::Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Installer {
    pub fn new(dir: PathBuf) -> Installer {
        let official = match parse_keys(OFFICIAL_KEYS, "SealPilot marketplace", true) {
            Ok(k) => k,
            Err(e) => {
                tracing::error!("keys/marketplace.pub is not a minisign public key: {e:#}");
                Vec::new()
            }
        };
        Installer {
            dir,
            blocked: Arc::default(),
            official: RwLock::new(official),
            fetcher: RwLock::new(Arc::new(HttpFetcher::default())),
            staged: Mutex::default(),
            market: Mutex::default(),
            revoked: Mutex::default(),
            problems: Mutex::default(),
            ops: tokio::sync::Mutex::new(()),
        }
    }

    fn fetcher(&self) -> Arc<dyn Fetcher> {
        self.fetcher
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn official_keys(&self) -> Vec<TrustedKey> {
        self.official
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn installed_dir(&self) -> PathBuf {
        self.dir.join("installed")
    }

    fn version_dir(&self, id: &str, version: &str) -> PathBuf {
        self.installed_dir().join(id).join(version)
    }

    pub fn is_blocked(&self, id: &str) -> bool {
        self.blocked
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .contains(id)
    }

    fn block(&self, id: &str, on: bool) {
        let mut b = self.blocked.write().unwrap_or_else(|p| p.into_inner());
        if on {
            b.insert(id.to_string());
        } else {
            b.remove(id);
        }
    }

    pub fn problems(&self) -> BTreeMap<String, String> {
        lock(&self.problems).clone()
    }

    // ---- plugins.lock ----

    pub fn read_lock(&self) -> anyhow::Result<LockFile> {
        let p = self.dir.join(LOCK_FILE);
        match std::fs::read(&p) {
            Ok(b) => {
                let l: LockFile = serde_json::from_slice(&b)
                    .with_context(|| format!("{} is not valid", p.display()))?;
                anyhow::ensure!(
                    l.schema == LOCK_SCHEMA,
                    "{} has schema {}, this version reads {LOCK_SCHEMA}",
                    p.display(),
                    l.schema
                );
                Ok(l)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(LockFile {
                schema: LOCK_SCHEMA,
                plugins: Vec::new(),
            }),
            Err(e) => Err(e.into()),
        }
    }

    fn write_lock(&self, l: &LockFile) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let mut l = l.clone();
        l.schema = LOCK_SCHEMA;
        l.plugins.sort_by(|a, b| a.id.cmp(&b.id));
        let tmp = self.dir.join(format!("{LOCK_FILE}.tmp"));
        std::fs::write(&tmp, serde_json::to_vec_pretty(&l)?)?;
        std::fs::rename(&tmp, self.dir.join(LOCK_FILE))?;
        Ok(())
    }

    pub fn locked(&self, id: &str) -> Option<Locked> {
        self.read_lock()
            .ok()?
            .plugins
            .into_iter()
            .find(|p| p.id == id)
    }
}

// ---- settings ----------------------------------------------------------------------------------------------

async fn setting(s: &AppState, key: &str) -> Option<String> {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(&s.db)
        .await
        .ok()
        .flatten()
}

async fn set_setting(s: &AppState, key: &str, value: Option<&str>) -> anyhow::Result<()> {
    match value {
        Some(v) => {
            sqlx::query("INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
                .bind(key)
                .bind(v)
                .execute(&s.db)
                .await?;
        }
        None => {
            sqlx::query("DELETE FROM settings WHERE key = ?")
                .bind(key)
                .execute(&s.db)
                .await?;
        }
    }
    Ok(())
}

pub async fn owner_keys(s: &AppState) -> Vec<OwnerKey> {
    setting(s, TRUSTED_KEYS_SETTING)
        .await
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

/// The keyring: the marketplace keys, then the owner's.
pub async fn keyring(s: &AppState) -> Vec<TrustedKey> {
    let mut keys = s.plug.install.official_keys();
    for k in owner_keys(s).await {
        match PublicKey::from_minisign(&k.key) {
            Ok(key) => keys.push(TrustedKey {
                name: k.name,
                key,
                official: false,
            }),
            Err(e) => tracing::warn!(key = %k.name, "trusted plugin key ignored: {e:#}"),
        }
    }
    keys
}

/// Adds an owner key. Returns its key id.
pub async fn add_owner_key(s: &AppState, name: &str, key: &str) -> Result<String, InstallError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(InstallError::stop("bad_key", "give the key a short name"));
    }
    let parsed = parse_keys(key, name, false)
        .map_err(|e| InstallError::stop("bad_key", format!("not a minisign public key: {e:#}")))?;
    let [k] = parsed.as_slice() else {
        return Err(InstallError::stop(
            "bad_key",
            "paste exactly one public key",
        ));
    };
    let id = k.key_id();
    if s.plug
        .install
        .official_keys()
        .iter()
        .any(|o| o.key_id() == id)
    {
        return Err(InstallError::stop(
            "bad_key",
            "this is the marketplace key; it is trusted already",
        ));
    }
    let mut keys = owner_keys(s).await;
    if keys
        .iter()
        .filter_map(|o| PublicKey::from_minisign(&o.key).ok())
        .any(|o| sp_plugin::sign::key_id_hex(&o.key_id) == id)
    {
        return Err(InstallError::stop("bad_key", "this key is trusted already"));
    }
    if keys.len() >= 32 {
        return Err(InstallError::stop("bad_key", "too many keys"));
    }
    keys.push(OwnerKey {
        name: name.into(),
        key: k.key.to_base64(),
        added_at: now_rfc3339(),
    });
    set_setting(
        s,
        TRUSTED_KEYS_SETTING,
        Some(&serde_json::to_string(&keys).map_err(anyhow::Error::from)?),
    )
    .await?;
    tracing::warn!(key_id = %id, "plugin signing key trusted");
    Ok(id)
}

/// Removes an owner key. Packages it signed stay installed but no longer load at the next start.
pub async fn remove_owner_key(s: &AppState, key_id: &str) -> anyhow::Result<bool> {
    let mut keys = owner_keys(s).await;
    let before = keys.len();
    keys.retain(|o| {
        PublicKey::from_minisign(&o.key)
            .map(|k| sp_plugin::sign::key_id_hex(&k.key_id) != key_id)
            .unwrap_or(false)
    });
    let removed = keys.len() != before;
    set_setting(
        s,
        TRUSTED_KEYS_SETTING,
        Some(&serde_json::to_string(&keys)?),
    )
    .await?;
    if removed {
        tracing::warn!(key_id, "plugin signing key removed");
    }
    Ok(removed)
}

/// The index URL in effect: the owner's, or [`DEFAULT_INDEX_URL`] if they never set one; `None` when they turned
/// the market off.
pub async fn index_url(s: &AppState) -> Option<String> {
    index_url_from(setting(s, INDEX_URL_SETTING).await.as_deref())
}

fn index_url_from(stored: Option<&str>) -> Option<String> {
    match stored.map(str::trim) {
        None => Some(DEFAULT_INDEX_URL.to_string()),
        Some(v) if v.is_empty() || v.eq_ignore_ascii_case(INDEX_URL_OFF) => None,
        Some(v) => Some(v.to_string()),
    }
}

/// Sets the index URL: the directory that holds `index.json`, `revoked.json` and their signatures. An empty value
/// (or `off`) turns the market off; it stays off, rather than falling back to [`DEFAULT_INDEX_URL`].
pub async fn set_index_url(s: &AppState, url: &str) -> Result<Option<String>, InstallError> {
    let url = url.trim();
    if url.is_empty() || url.eq_ignore_ascii_case(INDEX_URL_OFF) {
        set_setting(s, INDEX_URL_SETTING, Some(INDEX_URL_OFF)).await?;
        *lock(&s.plug.install.market) = None;
        return Ok(None);
    }
    let mut u = reqwest::Url::parse(url)
        .map_err(|e| InstallError::stop("bad_url", format!("not a URL: {e}")))?;
    if !allowed_url(&u)
        || u.cannot_be_a_base()
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return Err(InstallError::stop("bad_url", "the index URL must be https"));
    }
    u.set_query(None);
    u.set_fragment(None);
    let mut v: String = u.into();
    if v.ends_with("/index.json") {
        v.truncate(v.len() - "index.json".len());
    }
    if !v.ends_with('/') {
        v.push('/');
    }
    set_setting(s, INDEX_URL_SETTING, Some(&v)).await?;
    *lock(&s.plug.install.market) = None;
    Ok(Some(v))
}

// ---- consent -----------------------------------------------------------------------------------------------

fn kernel_manifest(files: &Files) -> anyhow::Result<Manifest> {
    let text = files
        .get(spx::PLUGIN_TOML)
        .ok_or_else(|| anyhow::anyhow!("plugin.toml is missing"))?;
    Ok(Manifest::parse(std::str::from_utf8(text)?)?)
}

fn permission_list(m: &Manifest) -> Vec<Value> {
    m.grants
        .iter()
        .map(|p| json!({"permission": p.to_string(), "risk": p.risk()}))
        .collect()
}

/// The permissions an upgrade must be consented to again: added and widened, plus `llm:use` when its purpose
/// text changed.
pub fn reconsent(d: &PermDiff, new: &sp_plugin::manifest::Manifest) -> Vec<String> {
    let mut out: Vec<String> = d
        .lines
        .iter()
        .filter(|l| matches!(l.change, Change::Added | Change::Widened))
        .map(|l| l.permission.clone())
        .collect();
    let uses_llm = new.permissions().iter().any(|p| p.key() == "llm:use");
    if d.llm_purpose_changed && uses_llm && !out.iter().any(|p| p == "llm:use") {
        out.push("llm:use".into());
    }
    out
}

/// What the consent dialog shows for a staged package.
fn consent_payload(token: &str, st: &Staged, upgrade: Option<(&Locked, &PermDiff)>) -> Value {
    let v = &st.verified;
    let m = kernel_manifest(&v.spx.files).ok();
    let name = m.as_ref().map(|m| json!(m.name.0)).unwrap_or(Value::Null);
    let description = m
        .as_ref()
        .map(|m| json!(m.description.0))
        .unwrap_or(Value::Null);
    json!({
        "token": token,
        "id": v.spx.manifest.id,
        "version": v.spx.manifest.version,
        "name": name,
        "description": description,
        "license": v.spx.manifest.license,
        "repository": v.spx.manifest.repository,
        "sha256": v.spx.sha256,
        "size": v.spx.size,
        "source": st.source,
        "signer": {"name": v.signed_by.signer, "key_id": v.signed_by.key_id, "official": v.signed_by.official},
        "trust": trust_name(st.trust),
        "world": v.world,
        "permissions": m.as_ref().map(permission_list).unwrap_or_default(),
        "risk": v.spx.manifest.risk(),
        "llm": m.as_ref().filter(|m| m.llm.use_llm).map(|m| json!({"purpose": m.llm.purpose})),
        "warnings": v.warnings.iter().map(|d| d.to_string()).collect::<Vec<_>>(),
        "attestation": st.attestation,
        "upgrade": upgrade.map(|(old, d)| json!({
            "from": old.version,
            "diff": d,
            "widened": d.needs_review(),
        })),
        "consent_required": st.consent_required,
        "expires_in_s": STAGE_TTL.as_secs(),
    })
}

fn refused(r: Refused) -> InstallError {
    InstallError::Refused(r)
}

/// The revocation list that applies to a package signed by `signer`: all of it when the marketplace signed the
/// list, otherwise only when the same key signed both.
fn revocations_for(list: Option<&RevokedList>, signer_key_id: &str) -> Option<Revoked> {
    let l = list?;
    (l.signer.official || l.signer.key_id == signer_key_id).then(|| l.list.clone())
}

/// Verifies a package with the keyring and the revocation list in force.
async fn verify_bytes(
    s: &AppState,
    bytes: &[u8],
    sig: &str,
    expect: &Expect,
) -> Result<Verified, InstallError> {
    let keys = keyring(s).await;
    // The signer is needed to pick the revocation list; check the signature first (cheap) for it.
    let (_, by) = verify::verify_signature(bytes, sig, &keys).map_err(refused)?;
    let revoked = revocations_for(lock(&s.plug.install.revoked).as_ref(), &by.key_id);
    let (bytes, sig) = (bytes.to_vec(), sig.to_string());
    let expect = expect.clone();
    // Parsing and inspecting a component is CPU work.
    tokio::task::spawn_blocking(move || {
        verify::verify_package(&bytes, &sig, &keys, revoked.as_ref(), &expect)
    })
    .await
    .map_err(|e| InstallError::Internal(e.into()))?
    .map_err(refused)
}

/// Verifies a package and keeps it for the owner's consent. Returns the consent payload.
pub async fn stage(
    s: &AppState,
    bytes: Vec<u8>,
    sig: String,
    source: &'static str,
    expect: Expect,
    attestation: Attestation,
) -> Result<Value, InstallError> {
    if sig.len() > MAX_SIG_BYTES {
        return Err(refused(Refused::BadSignatureFile {
            message: "the signature file is too large".into(),
        }));
    }
    let verified = verify_bytes(s, &bytes, &sig, &expect).await?;
    let id = verified.spx.manifest.id.clone();
    let trust = trust_for(&verified.signed_by, &id);
    let m = kernel_manifest(&verified.spx.files)
        .map_err(|e| InstallError::stop("manifest", format!("{e:#}")))?;
    m.check_trust(trust)
        .map_err(|e| InstallError::stop("trust", e.to_string()))?;
    let all: Vec<String> = m.grants.iter().map(|p| p.to_string()).collect();

    // The id must not belong to a built-in, a developer-directory or a process plugin.
    let current = s.plug.install.locked(&id);
    if current.is_none() && s.kernel.manifest(&id).is_some() {
        return Err(InstallError::stop(
            "id_taken",
            format!("{id} is already loaded from another source (built in, developer directory or process)"),
        ));
    }
    let mut diff = None;
    let consent_required = match &current {
        Some(old) if old.version == verified.spx.manifest.version => {
            if old.sha256 == verified.spx.sha256 {
                return Err(InstallError::stop(
                    "same_version",
                    format!("{id} {} is already installed", old.version),
                ));
            }
            return Err(InstallError::stop(
                "same_version",
                format!(
                    "{id} {} is installed from a different package; versions are immutable, so this one is refused",
                    old.version
                ),
            ));
        }
        Some(old) => {
            let old_files = read_installed_files(&s.plug.install, old)
                .map_err(|e| InstallError::stop("installed", format!("{e:#}")))?;
            let old_m = parse_sp_manifest(&old_files)?;
            let d = sp_plugin::diff::diff(Some(&old_m), &verified.spx.manifest);
            let need = reconsent(&d, &verified.spx.manifest);
            diff = Some((old.clone(), d));
            need
        }
        None => all.clone(),
    };

    let token = random_token();
    let st = Staged {
        verified,
        bytes,
        sig,
        source,
        attestation,
        trust,
        consent_required,
        all_permissions: all,
        at: Instant::now(),
    };
    let payload = consent_payload(&token, &st, diff.as_ref().map(|(o, d)| (o, d)));
    let mut staged = lock(&s.plug.install.staged);
    staged.retain(|_, v| v.at.elapsed() < STAGE_TTL);
    while staged.len() >= MAX_STAGED {
        let oldest = staged
            .iter()
            .min_by_key(|(_, v)| v.at)
            .map(|(k, _)| k.clone());
        match oldest {
            Some(k) => staged.remove(&k),
            None => break,
        };
    }
    staged.insert(token, st);
    Ok(payload)
}

fn parse_sp_manifest(files: &Files) -> Result<sp_plugin::manifest::Manifest, InstallError> {
    let text = files
        .get(spx::PLUGIN_TOML)
        .and_then(|b| std::str::from_utf8(b).ok())
        .ok_or_else(|| {
            InstallError::stop("installed", "the installed plugin.toml is unreadable")
        })?;
    sp_plugin::manifest::parse(text)
        .map_err(|e| InstallError::stop("installed", format!("installed plugin.toml: {e}")))
}

fn random_token() -> String {
    use rand::RngCore;
    let mut b = [0u8; 18];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

/// Drops a staged package.
pub fn cancel(s: &AppState, token: &str) -> bool {
    lock(&s.plug.install.staged).remove(token).is_some()
}

/// Installs a staged package once the owner consented. Returns the lock entry.
pub async fn confirm(
    s: &AppState,
    token: &str,
    consent: &[String],
    enable: bool,
) -> Result<Locked, InstallError> {
    let inst = &s.plug.install;
    let _g = inst.ops.lock().await;
    let st = {
        let mut staged = lock(&inst.staged);
        let st = staged
            .remove(token)
            .filter(|st| st.at.elapsed() < STAGE_TTL)
            .ok_or_else(|| InstallError::stop("expired", "this install expired; start again"))?;
        let missing: Vec<&String> = st
            .consent_required
            .iter()
            .filter(|p| !consent.contains(p))
            .collect();
        if !missing.is_empty() {
            let details = json!({"missing": missing});
            // Keep it staged: the owner may still agree.
            staged.insert(token.to_string(), st);
            return Err(InstallError::Stop {
                code: "consent_required",
                message: "every listed permission must be agreed to".into(),
                details,
            });
        }
        st
    };
    let v = &st.verified;
    let id = v.spx.manifest.id.clone();
    let version = v.spx.manifest.version.clone();

    // The revocation list may have changed while the dialog was open.
    if let Some(r) = revocations_for(lock(&inst.revoked).as_ref(), &v.signed_by.key_id)
        .and_then(|l| l.find(&id, &version, &v.spx.sha256).cloned())
    {
        return Err(refused(Refused::Revoked {
            reason: r.reason,
            revoked_at: r.revoked_at,
        }));
    }

    let mut lockfile = inst.read_lock()?;
    let current = lockfile.plugins.iter().find(|p| p.id == id).cloned();
    if current.is_none() && s.kernel.manifest(&id).is_some() {
        return Err(InstallError::stop(
            "id_taken",
            format!("{id} is already loaded"),
        ));
    }
    if current.as_ref().is_some_and(|c| c.version == version) {
        return Err(InstallError::stop(
            "same_version",
            format!("{id} {version} is already installed"),
        ));
    }

    let dir = inst.version_dir(&id, &version);
    write_version_dir(&dir, &st.bytes, &st.sig, &v.spx.files)?;

    let was_enabled = s
        .kernel
        .status()
        .into_iter()
        .any(|p| p.id == id && p.enabled);
    if current.is_some() && s.kernel.manifest(&id).is_some() {
        // Data stays: an upgrade keeps tables, KV and settings.
        s.kernel.uninstall(&id, false).await?;
        s.plug.wasm.forget(&id);
    }
    if let Err(e) = super::wasm::register_package(s, &v.spx.files, &dir, st.trust).await {
        // Put the previous version back.
        if let Some(c) = &current {
            if let Err(e2) = load_locked(s, c).await {
                tracing::error!(plugin = %id, "the previous version did not load again: {e2:#}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        return Err(InstallError::stop("register", format!("{e:#}")));
    }
    lock(&inst.problems).remove(&id);

    let mut entry = Locked {
        id: id.clone(),
        version: version.clone(),
        sha256: v.spx.sha256.clone(),
        signer: v.signed_by.signer.clone(),
        signer_key_id: v.signed_by.key_id.clone(),
        official_key: v.signed_by.official,
        trust: trust_name(st.trust).into(),
        installed_at: now_rfc3339(),
        source: st.source.into(),
        consented: st.all_permissions.clone(),
        attestation: st.attestation.clone(),
        revoked: None,
        previous: None,
    };
    if let Some(mut c) = current {
        c.previous = None;
        entry.previous = Some(Box::new(c));
    }
    lockfile.plugins.retain(|p| p.id != id);
    lockfile.plugins.push(entry.clone());
    inst.write_lock(&lockfile)?;
    prune_versions(inst, &entry);

    // Enabled only now, after consent; an upgrade of a running plugin keeps it running.
    if enable || was_enabled {
        if let Err(e) = s.kernel.enable(&id).await {
            tracing::warn!(plugin = %id, "installed but did not start: {e:#}");
        }
        s.kernel.settle().await;
    } else if s.kernel.status().iter().any(|p| p.id == id && p.enabled) {
        // `default = "on"` must not start a plugin the owner did not turn on.
        s.kernel.disable(&id).await?;
    }
    tracing::warn!(plugin = %id, %version, signer = %entry.signer_key_id, "plugin package installed");
    Ok(entry)
}

/// Keeps only the current and previous version directories of a plugin.
fn prune_versions(inst: &Installer, entry: &Locked) {
    let keep: HashSet<&str> = std::iter::once(entry.version.as_str())
        .chain(entry.previous.as_ref().map(|p| p.version.as_str()))
        .collect();
    let Ok(rd) = std::fs::read_dir(inst.installed_dir().join(&entry.id)) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !keep.contains(name.as_str()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// A path inside a package, made safe to join (the zip reader checks this too).
fn safe_rel(p: &str) -> Option<PathBuf> {
    let path = Path::new(p);
    if p.contains('\\') || p.is_empty() {
        return None;
    }
    path.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then(|| path.to_path_buf())
}

/// Writes `package.spx`, its signature and the unpacked files under a temporary name, then renames it into place.
fn write_version_dir(dir: &Path, bytes: &[u8], sig: &str, files: &Files) -> anyhow::Result<()> {
    let parent = dir.parent().context("version directory")?;
    std::fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        dir.file_name().and_then(|f| f.to_str()).unwrap_or("v"),
        random_token()
    ));
    let write = || -> anyhow::Result<()> {
        std::fs::create_dir_all(&tmp)?;
        std::fs::write(tmp.join(PACKAGE), bytes)?;
        std::fs::write(tmp.join(PACKAGE_SIG), sig)?;
        for (name, data) in files {
            let rel = safe_rel(name).with_context(|| format!("unsafe path in package: {name}"))?;
            if rel == Path::new(PACKAGE) || rel == Path::new(PACKAGE_SIG) {
                anyhow::bail!("reserved file name in package: {name}");
            }
            let to = tmp.join(rel);
            if let Some(p) = to.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::write(to, data)?;
        }
        Ok(())
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    if dir.exists() {
        // A leftover of a version that is not in the lock (an earlier install that failed, or pruned history).
        std::fs::remove_dir_all(dir)?;
    }
    std::fs::rename(&tmp, dir)?;
    Ok(())
}

fn read_installed(inst: &Installer, l: &Locked) -> anyhow::Result<(Vec<u8>, String)> {
    let dir = inst.version_dir(&l.id, &l.version);
    let bytes = std::fs::read(dir.join(PACKAGE)).with_context(|| format!("{}", dir.display()))?;
    let sig = std::fs::read_to_string(dir.join(PACKAGE_SIG))?;
    Ok((bytes, sig))
}

fn read_installed_files(inst: &Installer, l: &Locked) -> anyhow::Result<Files> {
    let (bytes, _) = read_installed(inst, l)?;
    Ok(spx::open_bytes(&bytes)?.files)
}

/// Verifies an installed version again (hash, signature, keyring, lint, imports) and registers it.
async fn load_locked(s: &AppState, l: &Locked) -> anyhow::Result<()> {
    let inst = &s.plug.install;
    let (bytes, sig) = read_installed(inst, l)?;
    let have = spx::sha256_hex(&bytes);
    anyhow::ensure!(
        have == l.sha256,
        "{} {}: the package on disk changed (sha256 {have}, plugins.lock says {})",
        l.id,
        l.version,
        l.sha256
    );
    let keys = keyring(s).await;
    let expect = Expect {
        sha256: Some(l.sha256.clone()),
        id: Some(l.id.clone()),
        version: Some(l.version.clone()),
    };
    // Revocation is not checked here: a revoked plugin stays listed (blocked) so the owner can remove it.
    let v = tokio::task::spawn_blocking(move || {
        verify::verify_package(&bytes, &sig, &keys, None, &expect)
    })
    .await??;
    let trust = trust_for(&v.signed_by, &l.id);
    if l.revoked.is_some() {
        inst.block(&l.id, true);
    }
    super::wasm::register_package(s, &v.spx.files, &inst.version_dir(&l.id, &l.version), trust)
        .await?;
    Ok(())
}

/// At start: the cached revocation list, then every package in `plugins.lock`, verified again. A package that
/// fails is not loaded and is reported in the plugin list.
pub async fn load_installed(s: &AppState) {
    let inst = &s.plug.install;
    if let Some(cached) = setting(s, REVOKED_SETTING).await {
        if let Err(e) = restore_revoked(s, &cached).await {
            tracing::warn!("cached revocation list ignored: {e:#}");
        }
    }
    let lockfile = match inst.read_lock() {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("plugins.lock: {e:#}");
            return;
        }
    };
    for l in &lockfile.plugins {
        if let Err(e) = load_locked(s, l).await {
            tracing::error!(plugin = %l.id, "installed plugin not loaded: {e:#}");
            lock(&inst.problems).insert(l.id.clone(), format!("{e:#}"));
        }
    }
    // Revocations known from the last check also cover packages installed since.
    apply_revocations(s).await;
}

#[derive(Serialize, Deserialize)]
struct CachedRevoked {
    json: String,
    sig: String,
}

async fn restore_revoked(s: &AppState, cached: &str) -> anyhow::Result<()> {
    let c: CachedRevoked = serde_json::from_str(cached)?;
    let keys = keyring(s).await;
    let (list, signer) = verify::verify_revoked(c.json.as_bytes(), &c.sig, &keys)?;
    *lock(&s.plug.install.revoked) = Some(RevokedList { list, signer });
    Ok(())
}

/// Rolls back to the previous version. Returns the new lock entry.
/// What rolling back `id` does to its tables: the migrations above the older version's last one, and which of
/// them cannot be undone.
#[derive(Debug, Clone, Serialize)]
pub struct RollbackPlan {
    pub from: String,
    pub to: String,
    /// The older version's last migration; everything above it belongs to the newer version.
    pub keep_through: i64,
    /// Applied migrations of the newer version, oldest first.
    pub revert: Vec<sealpilot_kernel::AppliedMigration>,
    /// Those without a down script: they stay applied if the owner goes ahead.
    pub irreversible: Vec<i64>,
}

async fn plan_for(s: &AppState, cur: &Locked, prev: &Locked) -> Result<RollbackPlan, InstallError> {
    let files = read_installed_files(&s.plug.install, prev)
        .map_err(|e| InstallError::stop("no_previous", format!("{e:#}")))?;
    let m =
        kernel_manifest(&files).map_err(|e| InstallError::stop("manifest", format!("{e:#}")))?;
    let keep_through = super::wasm::migrations_of(&files, &m)
        .map_err(|e| InstallError::stop("manifest", format!("{e:#}")))?
        .last()
        .map_or(0, |m| m.version);
    let revert: Vec<_> = s
        .kernel
        .applied_migrations(&cur.id)
        .await?
        .into_iter()
        .filter(|m| m.version > keep_through)
        .collect();
    let irreversible = revert
        .iter()
        .filter(|m| !m.reversible)
        .map(|m| m.version)
        .collect();
    Ok(RollbackPlan {
        from: cur.version.clone(),
        to: prev.version.clone(),
        keep_through,
        revert,
        irreversible,
    })
}

/// The rollback dialog's facts: see [`RollbackPlan`].
pub async fn rollback_plan(s: &AppState, id: &str) -> Result<RollbackPlan, InstallError> {
    let inst = &s.plug.install;
    let lockfile = inst.read_lock()?;
    let cur = lockfile
        .plugins
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or_else(|| {
            InstallError::stop("not_installed", format!("{id} is not an installed package"))
        })?;
    let prev = cur.previous.clone().ok_or_else(|| {
        InstallError::stop("no_previous", "there is no previous version to go back to")
    })?;
    plan_for(s, &cur, &prev).await
}

/// Goes back to the version kept before the last upgrade. The newer version's migrations are undone with their
/// down scripts; if any has none, `keep_newer_tables` must be set (the owner saw the warning) and nothing is
/// undone.
pub async fn rollback(
    s: &AppState,
    id: &str,
    keep_newer_tables: bool,
) -> Result<Locked, InstallError> {
    let inst = &s.plug.install;
    let _g = inst.ops.lock().await;
    let mut lockfile = inst.read_lock()?;
    let cur = lockfile
        .plugins
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or_else(|| {
            InstallError::stop("not_installed", format!("{id} is not an installed package"))
        })?;
    let prev = cur.previous.clone().ok_or_else(|| {
        InstallError::stop("no_previous", "there is no previous version to go back to")
    })?;
    if let Some(r) = revocations_for(lock(&inst.revoked).as_ref(), &prev.signer_key_id)
        .and_then(|l| l.find(&prev.id, &prev.version, &prev.sha256).cloned())
    {
        return Err(refused(Refused::Revoked {
            reason: r.reason,
            revoked_at: r.revoked_at,
        }));
    }
    // Verify the old package before stopping the current one.
    let (bytes, sig) = read_installed(inst, &prev)
        .map_err(|e| InstallError::stop("no_previous", format!("{e:#}")))?;
    let expect = Expect {
        sha256: Some(prev.sha256.clone()),
        id: Some(prev.id.clone()),
        version: Some(prev.version.clone()),
    };
    let v = verify_bytes(s, &bytes, &sig, &expect).await?;
    let trust = trust_for(&v.signed_by, id);
    let plan = plan_for(s, &cur, &prev).await?;
    if !plan.irreversible.is_empty() && !keep_newer_tables {
        return Err(InstallError::Stop {
            code: "irreversible_migrations",
            message: format!(
                "version {} changed the plugin's tables in a way it cannot undo (migrations {}); \
                 going back keeps those changes",
                plan.from,
                plan.irreversible
                    .iter()
                    .map(|v| format!("{v:04}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            details: serde_json::to_value(&plan).unwrap_or(Value::Null),
        });
    }
    let was_enabled = s
        .kernel
        .status()
        .into_iter()
        .any(|p| p.id == id && p.enabled);
    if plan.irreversible.is_empty() && !plan.revert.is_empty() && s.kernel.manifest(id).is_some() {
        s.kernel.disable(id).await?;
        if let Err(e) = s.kernel.revert_migrations(id, plan.keep_through).await {
            if was_enabled {
                if let Err(e2) = s.kernel.enable(id).await {
                    tracing::error!(plugin = %id, "did not start again: {e2:#}");
                }
            }
            return Err(InstallError::stop("migrations", format!("{e:#}")));
        }
    }
    if s.kernel.manifest(id).is_some() {
        s.kernel.uninstall(id, false).await?;
        s.plug.wasm.forget(id);
    }
    let dir = inst.version_dir(id, &prev.version);
    if let Err(e) = super::wasm::register_package(s, &v.spx.files, &dir, trust).await {
        if let Err(e2) = load_locked(s, &cur).await {
            tracing::error!(plugin = %id, "the current version did not load again: {e2:#}");
        }
        return Err(InstallError::stop("register", format!("{e:#}")));
    }
    let mut entry = (*prev).clone();
    let mut old = cur;
    old.previous = None;
    entry.previous = Some(Box::new(old));
    lockfile.plugins.retain(|p| p.id != id);
    lockfile.plugins.push(entry.clone());
    inst.write_lock(&lockfile)?;
    if was_enabled {
        if let Err(e) = s.kernel.enable(id).await {
            tracing::warn!(plugin = %id, "rolled back but did not start: {e:#}");
        }
        s.kernel.settle().await;
    }
    tracing::warn!(plugin = %id, version = %entry.version, "plugin rolled back");
    Ok(entry)
}

/// After the kernel uninstalled `id`: removes an installed package's files and lock entry. No-op for plugins
/// that are not packages.
pub async fn forget_package(s: &AppState, id: &str) -> anyhow::Result<bool> {
    let inst = &s.plug.install;
    let _g = inst.ops.lock().await;
    let mut lockfile = inst.read_lock()?;
    let before = lockfile.plugins.len();
    lockfile.plugins.retain(|p| p.id != id);
    let was = lockfile.plugins.len() != before;
    if was {
        inst.write_lock(&lockfile)?;
    }
    if sealpilot_kernel::validate_id(id).is_ok() {
        let d = inst.installed_dir().join(id);
        if d.exists() {
            std::fs::remove_dir_all(&d)?;
        }
    }
    inst.block(id, false);
    lock(&inst.problems).remove(id);
    Ok(was)
}

// ---- marketplace ---------------------------------------------------------------------------------------------

fn join_url(base: &str, rel: &str) -> anyhow::Result<String> {
    let b = reqwest::Url::parse(base)?;
    let u = b.join(rel)?;
    anyhow::ensure!(allowed_url(&u), "only https URLs are fetched: {u}");
    Ok(u.into())
}

/// `https://github.com/<owner>/<repo>/releases/download/…` → `owner/repo`.
pub fn release_repo(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url).ok()?;
    if u.scheme() != "https" || u.host_str() != Some("github.com") {
        return None;
    }
    let seg: Vec<&str> = u.path_segments()?.collect();
    match seg.as_slice() {
        [owner, repo, "releases", "download", ..] => {
            let r = format!("{owner}/{repo}");
            attest::valid_repo(&r).then_some(r)
        }
        _ => None,
    }
}

/// Fetches and verifies `index.json` and `revoked.json`, applies the revocations to installed plugins, and
/// returns the listing for the Market tab.
pub async fn check_market(s: &AppState) -> Result<Value, InstallError> {
    let Some(base) = index_url(s).await else {
        return Ok(json!({"configured": false}));
    };
    let inst = &s.plug.install;
    let f = inst.fetcher();
    let keys = keyring(s).await;
    let get = |name: &'static str, max: usize| {
        let f = f.clone();
        let base = base.clone();
        async move {
            let url = join_url(&base, name)?;
            f.get(&url, max)
                .await
                .with_context(|| format!("fetching {name}"))
        }
    };
    let net = |e: anyhow::Error| InstallError::stop("fetch", format!("{e:#}"));
    let index_bytes = get("index.json", MAX_INDEX_BYTES)
        .await
        .map_err(|e| index_unreachable(&base, e))?;
    let index_sig = get("index.json.minisig", MAX_SIG_BYTES)
        .await
        .map_err(net)?;
    let index_sig = String::from_utf8(index_sig).map_err(|_| {
        refused(Refused::BadSignatureFile {
            message: "not text".into(),
        })
    })?;
    let (index, index_signer) =
        verify::verify_index(&index_bytes, &index_sig, &keys).map_err(refused)?;
    let revoked_bytes = get("revoked.json", MAX_INDEX_BYTES).await.map_err(net)?;
    let revoked_sig = get("revoked.json.minisig", MAX_SIG_BYTES)
        .await
        .map_err(net)?;
    let revoked_sig = String::from_utf8(revoked_sig).map_err(|_| {
        refused(Refused::BadSignatureFile {
            message: "not text".into(),
        })
    })?;
    let (revoked, revoked_signer) =
        verify::verify_revoked(&revoked_bytes, &revoked_sig, &keys).map_err(refused)?;
    if revoked_signer.key_id != index_signer.key_id {
        return Err(InstallError::stop(
            "signer",
            "index.json and revoked.json are signed by different keys",
        ));
    }

    *lock(&inst.revoked) = Some(RevokedList {
        list: revoked.clone(),
        signer: revoked_signer,
    });
    let cache = CachedRevoked {
        json: String::from_utf8_lossy(&revoked_bytes).into_owned(),
        sig: revoked_sig,
    };
    if let Err(e) = set_setting(
        s,
        REVOKED_SETTING,
        Some(&serde_json::to_string(&cache).map_err(anyhow::Error::from)?),
    )
    .await
    {
        tracing::warn!("revocation list not cached: {e:#}");
    }
    *lock(&inst.market) = Some(MarketCheck {
        url: base.clone(),
        index: index.clone(),
        at: Instant::now(),
    });
    let newly_revoked = apply_revocations(s).await;
    Ok(listing(
        s,
        &base,
        &index,
        &index_signer,
        &revoked,
        newly_revoked,
    ))
}

/// The index could not be fetched (unreachable, 404, …). For the official marketplace that means it is not public
/// yet (its repository is private): a calm state for the Market tab rather than a network error.
fn index_unreachable(base: &str, e: anyhow::Error) -> InstallError {
    if base == DEFAULT_INDEX_URL {
        tracing::info!("official plugin marketplace not reachable: {e:#}");
        InstallError::Stop {
            code: "fetch",
            message: "The SealPilot plugin marketplace is not public yet.".into(),
            details: json!({"reason": "not_public", "index_url": base}),
        }
    } else {
        InstallError::stop("fetch", format!("{e:#}"))
    }
}

fn listing(
    s: &AppState,
    base: &str,
    index: &Index,
    signer: &SignedBy,
    revoked: &Revoked,
    newly_revoked: Vec<String>,
) -> Value {
    let lockfile = s.plug.install.read_lock().unwrap_or_default();
    let installed: HashMap<&str, &Locked> = lockfile
        .plugins
        .iter()
        .map(|l| (l.id.as_str(), l))
        .collect();
    let mut categories = std::collections::BTreeSet::new();
    let plugins: Vec<Value> = index
        .plugins
        .iter()
        .filter(|e| e.kind == "wasm")
        .map(|e| {
            if let Some(c) = &e.category {
                categories.insert(c.clone());
            }
            let mine = installed.get(e.id.as_str());
            let tier = match (signer.official, sp_plugin::manifest::is_reserved(&e.id)) {
                (true, true) => "official",
                (true, false) => "reviewed",
                (false, _) => "developer",
            };
            let rev = revoked.find(&e.id, &e.version, &e.sha256);
            let update = mine.is_some_and(|m| newer(&e.version, &m.version));
            json!({
                "entry": e,
                "tier": tier,
                "installed_version": mine.map(|m| &m.version),
                "update_available": update,
                "revoked": rev.map(|r| json!({"reason": r.reason, "revoked_at": r.revoked_at})),
            })
        })
        .collect();
    let installed_revoked: Vec<Value> = lockfile
        .plugins
        .iter()
        .filter_map(|l| l.revoked.as_ref().map(|r| json!({"id": l.id, "version": l.version, "reason": r.reason, "revoked_at": r.revoked_at})))
        .collect();
    json!({
        "configured": true,
        "index_url": base,
        "generated_at": index.generated_at,
        "signer": {"name": signer.signer, "key_id": signer.key_id, "official": signer.official},
        "plugins": plugins,
        "categories": categories,
        "installed_revoked": installed_revoked,
        "newly_revoked": newly_revoked,
    })
}

/// `a` is a higher semver than `b`.
fn newer(a: &str, b: &str) -> bool {
    match (semver::Version::parse(a), semver::Version::parse(b)) {
        (Ok(a), Ok(b)) => a > b,
        _ => false,
    }
}

/// Stops and marks every installed package the revocation list in force covers; tells the owner about the
/// ones not marked before. Returns their ids.
pub async fn apply_revocations(s: &AppState) -> Vec<String> {
    let inst = &s.plug.install;
    let list = lock(&inst.revoked).clone();
    let Some(list) = list else {
        return Vec::new();
    };
    let _g = inst.ops.lock().await;
    let Ok(mut lockfile) = inst.read_lock() else {
        return Vec::new();
    };
    let mut newly = Vec::new();
    let mut hits = Vec::new();
    for l in lockfile.plugins.iter_mut() {
        let Some(r) = revocations_for(Some(&list), &l.signer_key_id)
            .and_then(|rl| rl.find(&l.id, &l.version, &l.sha256).cloned())
        else {
            continue;
        };
        inst.block(&l.id, true);
        hits.push(l.id.clone());
        if l.revoked.is_none() {
            l.revoked = Some(RevokedMark {
                reason: r.reason.clone(),
                revoked_at: r.revoked_at.clone(),
                noticed_at: now_rfc3339(),
            });
            newly.push((l.id.clone(), l.version.clone(), r.reason.clone()));
        }
    }
    if !newly.is_empty() {
        if let Err(e) = inst.write_lock(&lockfile) {
            tracing::error!("plugins.lock not updated with revocations: {e:#}");
        }
    }
    drop(_g);
    for id in &hits {
        if s.kernel.status().iter().any(|p| &p.id == id && p.enabled) {
            if let Err(e) = s.kernel.disable(id).await {
                tracing::error!(plugin = %id, "revoked plugin not stopped: {e:#}");
            }
        }
    }
    for (id, version, reason) in &newly {
        tracing::error!(plugin = %id, %version, %reason, "installed plugin revoked by the marketplace; stopped");
        let n = sealpilot_kernel::Notification {
            title: format!("插件已被撤销 / Plugin revoked: {id}"),
            body: format!(
                "{id} {version} 已被市场撤销并停用。原因：{reason}\n{id} {version} was revoked by the marketplace and has been turned off. Reason: {reason}"
            ),
            level: sealpilot_kernel::NotifyLevel::Warn,
            url: Some("/plugins".into()),
            plugin: String::new(),
        };
        if let Err(e) = s.kernel.notify_owner(n).await {
            tracing::warn!(plugin = %id, "revocation notice not sent: {e:#}");
        }
    }
    newly.into_iter().map(|(id, _, _)| id).collect()
}

/// Verifies an index entry's attestation, when it has one.
async fn attestation_for(
    f: &dyn Fetcher,
    base: &str,
    e: &IndexEntry,
) -> Result<Attestation, InstallError> {
    let Some(url) = &e.attestation_url else {
        return Ok(Attestation::none());
    };
    let url =
        join_url(base, url).map_err(|x| InstallError::stop("attestation", format!("{x:#}")))?;
    let Some(repo) = release_repo(&url) else {
        return Ok(Attestation::unchecked(
            Some(url),
            "not a GitHub release URL; only the signature was checked",
        ));
    };
    let bundle = f.get(&url, MAX_ATTESTATION_BYTES).await.map_err(|x| {
        InstallError::stop("attestation", format!("fetching the attestation: {x:#}"))
    })?;
    let sha = e.sha256.clone();
    let url2 = url.clone();
    let a = tokio::task::spawn_blocking(move || attest::verify(&sha, &bundle, &repo, Some(url2)))
        .await
        .map_err(|x| InstallError::Internal(x.into()))?;
    if a.status != "verified" {
        return Err(InstallError::Stop {
            code: "attestation",
            message: format!(
                "the build attestation did not verify: {}",
                a.detail.clone().unwrap_or_default()
            ),
            details: json!(a),
        });
    }
    Ok(a)
}

/// Downloads a marketplace package and stages it. Uses the index from the last check if it is recent.
pub async fn stage_from_market(
    s: &AppState,
    id: &str,
    version: Option<&str>,
) -> Result<Value, InstallError> {
    let fresh = lock(&s.plug.install.market)
        .clone()
        .filter(|m| m.at.elapsed() < INDEX_FRESH);
    let check = match fresh {
        Some(c) => c,
        None => {
            check_market(s).await?;
            lock(&s.plug.install.market).clone().ok_or_else(|| {
                InstallError::stop("not_configured", "no marketplace index is configured")
            })?
        }
    };
    let entry = check
        .index
        .plugins
        .iter()
        .filter(|e| e.id == id && version.is_none_or(|v| v == e.version))
        .max_by(|a, b| {
            semver::Version::parse(&a.version)
                .ok()
                .cmp(&semver::Version::parse(&b.version).ok())
        })
        .cloned()
        .ok_or_else(|| InstallError::stop("not_listed", format!("{id} is not in the index")))?;
    if entry.kind != "wasm" {
        return Err(refused(Refused::NotWasm));
    }
    if entry.size as usize > spx::MAX_SPX_BYTES {
        return Err(refused(Refused::TooLarge {
            size: entry.size as usize,
            limit: spx::MAX_SPX_BYTES,
        }));
    }
    let f = s.plug.install.fetcher();
    let net = |e: anyhow::Error| InstallError::stop("fetch", format!("{e:#}"));
    let pkg_url = join_url(&check.url, &entry.url).map_err(net)?;
    let sig_url = join_url(&check.url, &entry.signature_url).map_err(net)?;
    let bytes = f.get(&pkg_url, entry.size as usize).await.map_err(net)?;
    let sig = f.get(&sig_url, MAX_SIG_BYTES).await.map_err(net)?;
    let sig = String::from_utf8(sig).map_err(|_| {
        refused(Refused::BadSignatureFile {
            message: "not text".into(),
        })
    })?;
    // The hash is checked before the attestation is fetched: no point checking provenance of the wrong file.
    if spx::sha256_hex(&bytes) != entry.sha256 {
        return Err(refused(Refused::Mismatch {
            message: format!(
                "the download does not have the sha256 the index lists ({})",
                entry.sha256
            ),
        }));
    }
    let attestation = attestation_for(f.as_ref(), &check.url, &entry).await?;
    let expect = Expect {
        sha256: Some(entry.sha256.clone()),
        id: Some(entry.id.clone()),
        version: Some(entry.version.clone()),
    };
    stage(s, bytes, sig, "market", expect, attestation).await
}

/// Installed packages for the page: the lock entries and load problems.
pub fn installed(s: &AppState) -> Value {
    let lockfile = s.plug.install.read_lock().unwrap_or_default();
    json!({
        "plugins": lockfile.plugins,
        "problems": s.plug.install.problems(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_repos_are_parsed() {
        assert_eq!(
            release_repo("https://github.com/sealpilot/market/releases/download/acme.stats-v1.0.0/acme.stats-1.0.0.spx.sigstore.json").as_deref(),
            Some("sealpilot/market")
        );
        assert_eq!(
            release_repo("https://evil.example/sealpilot/market/releases/download/x"),
            None
        );
        assert_eq!(
            release_repo("http://github.com/a/b/releases/download/x"),
            None
        );
        assert_eq!(release_repo("https://github.com/a/b/blob/main/x"), None);
    }

    #[test]
    fn index_url_defaults_to_the_marketplace_and_can_be_turned_off() {
        assert_eq!(index_url_from(None).as_deref(), Some(DEFAULT_INDEX_URL));
        assert_eq!(index_url_from(Some("off")), None);
        assert_eq!(index_url_from(Some(" OFF ")), None);
        assert_eq!(index_url_from(Some("")), None);
        assert_eq!(
            index_url_from(Some("https://example.com/market/")).as_deref(),
            Some("https://example.com/market/")
        );
        let u = reqwest::Url::parse(DEFAULT_INDEX_URL).unwrap();
        assert!(allowed_url(&u) && DEFAULT_INDEX_URL.ends_with('/'));
        assert_eq!(
            join_url(DEFAULT_INDEX_URL, "index.json").unwrap(),
            "https://raw.githubusercontent.com/beyond009/sealpilot-plugins/main/index.json"
        );
    }

    #[test]
    fn the_marketplace_key_is_compiled_in() {
        let k = parse_keys(OFFICIAL_KEYS, "m", true).unwrap();
        assert_eq!(k.len(), 1);
        assert_eq!(k[0].key_id(), "5E5DD20719F7F641");
    }

    #[test]
    fn only_https_or_loopback_is_fetched() {
        let ok = |u: &str| allowed_url(&reqwest::Url::parse(u).unwrap());
        assert!(ok("https://example.com/index.json"));
        assert!(ok("http://127.0.0.1:8080/index.json"));
        assert!(ok("http://localhost/x"));
        assert!(!ok("http://example.com/index.json"));
        assert!(!ok("file:///etc/passwd"));
        assert!(!ok("ftp://example.com/x"));
    }

    #[test]
    fn package_paths_are_relative() {
        assert!(safe_rel("client/index.js").is_some());
        assert!(safe_rel("../x").is_none());
        assert!(safe_rel("/etc/x").is_none());
        assert!(safe_rel("a\\b").is_none());
        assert!(safe_rel("").is_none());
    }
}
