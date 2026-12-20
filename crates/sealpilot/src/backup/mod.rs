//! Encrypted offsite backups of the database (docs/deploy.md, "Backups").
//!
//! - `sealpilot backup` and the daily run (opt-in, off by default) take an online snapshot, compress it and encrypt
//!   it to the owner's age public keys ([`archive`]); the server never holds a key that opens a backup.
//! - Destinations: a local folder (`SEALPILOT_BACKUP_DIR`, default `<data dir>/backups`), always, kept by
//!   [`retention`]; optionally the assets of a release in a private GitHub repository ([`github`]); and pull mode,
//!   `scripts/pull-backup.sh`, run by the owner over ssh.
//! - `sealpilot restore --from <file> --identity <age key file>` checks and restores one ([`restore`]).
//!
//! Account keys, channel tokens and model keys are sealed inside the database, so they travel in the backup still
//! sealed by the master key. The master key itself is never in a backup: the owner keeps a copy elsewhere.
//!
//! Settings live in `settings`: `backup` (JSON), `backup_status` (JSON), `backup_github_token` (sealed).

pub mod archive;
pub mod github;
pub mod retention;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::SqlitePool;

use crate::auth::Authed;
use crate::crypto::Sealer;
use crate::{now_ms, ApiError, AppState};

const SETTINGS_KEY: &str = "backup";
const STATUS_KEY: &str = "backup_status";
const TOKEN_KEY: &str = "backup_github_token";
/// The sealing context of the GitHub token.
const TOKEN_CONTEXT: &str = "backup:github";
/// Who the audit trail names for backup runs.
const AUDIT_ID: &str = "app.backup";

fn default_hour() -> u8 {
    3
}

/// The owner's choices.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// The daily run. Off until the owner turns it on.
    #[serde(default)]
    pub enabled: bool,
    /// The hour of the daily run, in the owner's time zone (the one the rules use).
    #[serde(default = "default_hour")]
    pub hour: u8,
    /// age X25519 public keys (`age1…`). Every one of them can open the backups.
    #[serde(default)]
    pub recipients: Vec<String>,
    /// `owner/name` of a private repository; None keeps backups local (and pull mode).
    #[serde(default)]
    pub github_repo: Option<String>,
    #[serde(default)]
    pub github_tag: Option<String>,
    /// When the daily run was turned on (the first run is the next hour after it).
    #[serde(default)]
    pub enabled_at: Option<i64>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            enabled: false,
            hour: default_hour(),
            recipients: Vec::new(),
            github_repo: None,
            github_tag: None,
            enabled_at: None,
        }
    }
}

impl Settings {
    fn tag(&self) -> String {
        self.github_tag
            .clone()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| github::DEFAULT_TAG.to_string())
    }
}

/// What the last runs did.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub last_ok_at: Option<i64>,
    pub last_size: Option<u64>,
    pub last_file: Option<String>,
    #[serde(default)]
    pub last_destinations: Vec<String>,
    pub last_attempt_at: Option<i64>,
    pub last_error: Option<String>,
    pub last_error_at: Option<i64>,
    /// A failure alert went out and no run has succeeded since: later failures stay quiet.
    #[serde(default)]
    pub alerted: bool,
}

/// What one run produced.
#[derive(Debug, Clone)]
pub struct Report {
    pub file: PathBuf,
    pub size: u64,
    pub sha256: String,
    pub destinations: Vec<String>,
    pub pruned_local: usize,
    pub pruned_github: usize,
}

/// A run that failed, maybe after writing the local file.
#[derive(Debug)]
pub struct Failure {
    pub error: anyhow::Error,
    pub partial: Option<Report>,
}

impl<E: Into<anyhow::Error>> From<E> for Failure {
    fn from(e: E) -> Self {
        Failure {
            error: e.into(),
            partial: None,
        }
    }
}

/// The backups' place in the app state.
pub struct Backups {
    pub dir: PathBuf,
    /// One run at a time.
    pub running: tokio::sync::Mutex<()>,
    pub transport: StdMutex<Arc<dyn github::Transport>>,
    /// Settings changed: the scheduler looks again.
    pub wake: tokio::sync::Notify,
}

impl Backups {
    pub fn new(dir: PathBuf) -> Backups {
        Backups {
            dir,
            running: tokio::sync::Mutex::new(()),
            transport: StdMutex::new(Arc::new(github::Reqwest::default())),
            wake: tokio::sync::Notify::new(),
        }
    }
    fn transport(&self) -> Arc<dyn github::Transport> {
        self.transport
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    /// Tests: GitHub requests go to `t`.
    #[cfg(test)]
    pub fn set_transport(&self, t: Arc<dyn github::Transport>) {
        *self.transport.lock().unwrap() = t;
    }
}

/// Where local backups go: `SEALPILOT_BACKUP_DIR`, else `<data dir>/backups`.
pub fn dir_from_env(data_dir: &Path) -> PathBuf {
    match std::env::var("SEALPILOT_BACKUP_DIR") {
        Ok(d) if !d.trim().is_empty() => PathBuf::from(d.trim()),
        _ => data_dir.join("backups"),
    }
}

async fn get_json<T: for<'de> Deserialize<'de> + Default>(db: &SqlitePool, key: &str) -> Result<T> {
    let v: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(db)
        .await?;
    Ok(v.and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default())
}

async fn put(db: &SqlitePool, key: &str, value: &str) -> Result<()> {
    sqlx::query("INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(key)
        .bind(value)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn load_settings(db: &SqlitePool) -> Result<Settings> {
    get_json(db, SETTINGS_KEY).await
}

pub async fn load_status(db: &SqlitePool) -> Result<Status> {
    get_json(db, STATUS_KEY).await
}

async fn save_status(db: &SqlitePool, s: &Status) -> Result<()> {
    put(db, STATUS_KEY, &serde_json::to_string(s)?).await
}

async fn token_set(db: &SqlitePool) -> Result<bool> {
    let v: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
        .bind(TOKEN_KEY)
        .fetch_optional(db)
        .await?;
    Ok(v.is_some_and(|v| !v.is_empty()))
}

/// The GitHub token, opened. Never logged; errors do not carry it.
async fn load_token(db: &SqlitePool, sealer: &Sealer) -> Result<github::Token> {
    let v: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
        .bind(TOKEN_KEY)
        .fetch_optional(db)
        .await?;
    let sealed = v
        .filter(|v| !v.is_empty())
        .ok_or_else(|| anyhow!("no GitHub token is stored: add one on the Backups card"))?;
    let plain = sealer.open(TOKEN_CONTEXT, &sealed)?;
    Ok(github::Token::new(String::from_utf8(plain).map_err(
        |_| anyhow!("the stored GitHub token is damaged"),
    )?))
}

async fn store_token(db: &SqlitePool, sealer: &Sealer, token: &str) -> Result<()> {
    put(
        db,
        TOKEN_KEY,
        &sealer.seal(TOKEN_CONTEXT, token.as_bytes())?,
    )
    .await
}

/// An audit entry (no payload: what ran and whether it worked).
async fn audit(db: &SqlitePool, what: &str, ok: bool) {
    let r =
        sqlx::query("INSERT INTO kernel_audit (ts, plugin, permission, ok) VALUES (?, ?, ?, ?)")
            .bind(now_ms())
            .bind(AUDIT_ID)
            .bind(what)
            .bind(ok as i64)
            .execute(db)
            .await;
    if let Err(e) = r {
        tracing::debug!("backup audit entry not written: {e}");
    }
}

/// The local backups in `dir` (name, when made).
fn local_backups(dir: &Path) -> Result<Vec<(String, chrono::DateTime<chrono::Utc>)>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let name = e?.file_name().to_string_lossy().into_owned();
        if let Some(t) = archive::parse_name(&name) {
            out.push((name, t));
        }
    }
    Ok(out)
}

/// Deletes the local backups (and their sidecars) the retention rule no longer keeps.
pub fn prune_local(dir: &Path) -> Result<usize> {
    let gone = retention::to_delete(&local_backups(dir)?, retention::POLICY);
    for name in &gone {
        let p = dir.join(name);
        std::fs::remove_file(&p).with_context(|| format!("delete {}", p.display()))?;
        let _ = std::fs::remove_file(archive::sidecar_path(&p));
    }
    Ok(gone.len())
}

fn create_dir_private(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// What a run needs; the server and the CLI fill it in.
pub struct Job<'a> {
    pub db: &'a SqlitePool,
    pub sealer: &'a Sealer,
    pub dir: &'a Path,
    pub transport: Arc<dyn github::Transport>,
    pub settings: &'a Settings,
    /// Skip the GitHub destination this time.
    pub skip_github: bool,
}

/// One backup: snapshot, encrypt, write locally, prune, then GitHub if set up.
pub async fn run_once(job: &Job<'_>) -> Result<Report, Failure> {
    let recipients = archive::parse_recipients(&job.settings.recipients)?;
    if recipients.is_empty() {
        return Err(anyhow!("no age public key is set: add one on the Backups card").into());
    }
    create_dir_private(job.dir)?;
    // Names have whole seconds. A new backup is always named after every backup already there (a second run
    // within the same second, or a clock set back), so retention never takes it for an old one.
    let mut at = now_ms();
    if let Some(newest) = local_backups(job.dir)?
        .iter()
        .map(|(_, t)| t.timestamp_millis())
        .max()
    {
        if at < newest + 1000 {
            at = newest + 1000;
        }
    }
    let name = archive::file_name(at);
    let out = job.dir.join(&name);
    let tmp = tempfile::Builder::new()
        .prefix(".snapshot-")
        .tempdir_in(job.dir)
        .context("temporary folder in the backup folder")?;
    let snap = tmp.path().join(archive::DB_NAME);
    archive::snapshot(job.db, &snap).await?;
    let manifest = archive::manifest_for(&snap, at).await?;
    let side = {
        let (snap, out) = (snap.clone(), out.clone());
        tokio::task::spawn_blocking(move || archive::pack(&snap, &manifest, &recipients, &out))
            .await
            .map_err(|e| anyhow!("backup task: {e}"))??
    };
    drop(tmp);
    let mut report = Report {
        file: out.clone(),
        size: side.size,
        sha256: side.sha256.clone(),
        destinations: vec!["local".into()],
        pruned_local: 0,
        pruned_github: 0,
    };
    report.pruned_local = match prune_local(job.dir) {
        Ok(n) => n,
        Err(e) => {
            return Err(Failure {
                error: e.context("prune old local backups"),
                partial: Some(report),
            })
        }
    };
    let repo = job
        .settings
        .github_repo
        .clone()
        .filter(|r| !r.is_empty() && !job.skip_github);
    if let Some(repo) = repo {
        let r = async {
            let token = load_token(job.db, job.sealer).await?;
            let client = github::Client {
                transport: job.transport.clone(),
                token,
                repo,
            };
            let files = vec![
                (name.clone(), tokio::fs::read(&out).await?),
                (
                    format!("{name}{}", archive::SIDECAR_EXT),
                    tokio::fs::read(archive::sidecar_path(&out)).await?,
                ),
            ];
            let n = github::push(&client, &job.settings.tag(), &files).await;
            // The token's scrub, applied to anything that might have come back.
            n.map_err(|e| anyhow!("{}", client.token.scrub(&format!("{e:#}"))))
        }
        .await;
        audit(job.db, "backup:github", r.is_ok()).await;
        match r {
            Ok(n) => {
                report.pruned_github = n;
                report.destinations.push("github".into());
            }
            Err(e) => {
                return Err(Failure {
                    error: e,
                    partial: Some(report),
                })
            }
        }
    }
    Ok(report)
}

/// Records a run in `backup_status`. Returns the new status and whether a failure alert is due.
async fn record(db: &SqlitePool, r: &Result<Report, Failure>) -> Result<(Status, bool)> {
    let mut s = load_status(db).await?;
    let now = now_ms();
    s.last_attempt_at = Some(now);
    let mut alert = false;
    match r {
        Ok(rep) => {
            s.last_ok_at = Some(now);
            s.last_size = Some(rep.size);
            s.last_file = rep
                .file
                .file_name()
                .map(|f| f.to_string_lossy().into_owned());
            s.last_destinations = rep.destinations.clone();
            s.last_error = None;
            s.last_error_at = None;
            s.alerted = false;
        }
        Err(f) => {
            s.last_error = Some(format!("{:#}", f.error).chars().take(500).collect());
            s.last_error_at = Some(now);
            alert = !s.alerted;
            s.alerted = true;
        }
    }
    save_status(db, &s).await?;
    Ok((s, alert))
}

/// The failure alert, in the owner's alert language.
pub fn alert_text(lang: &str, error: &str, last_ok: Option<i64>, offset_min: i32) -> String {
    let when = last_ok
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|t| {
            let off = chrono::FixedOffset::east_opt(offset_min * 60)
                .unwrap_or_else(|| chrono::FixedOffset::east_opt(0).expect("zero offset"));
            t.with_timezone(&off).format("%Y-%m-%d %H:%M").to_string()
        });
    if lang == "zh" {
        format!(
            "SealPilot 备份失败：{error}\n上次成功备份：{}。修好之前不会再提醒；在插件页的「备份」卡片查看。",
            when.unwrap_or_else(|| "从未".into())
        )
    } else {
        format!(
            "SealPilot backup failed: {error}\nLast good backup: {}. No more alerts until a backup succeeds; see the Backups card on the Plugins page.",
            when.unwrap_or_else(|| "never".into())
        )
    }
}

/// A run from the server (schedule or button): one at a time, recorded, alerted once on failure, audited.
pub async fn run_recorded(state: &AppState, trigger: &str) -> Result<Report, Failure> {
    let Ok(_guard) = state.backup.running.try_lock() else {
        return Err(anyhow!("a backup is already running").into());
    };
    let settings = load_settings(&state.db).await?;
    let job = Job {
        db: &state.db,
        sealer: &state.sealer,
        dir: &state.backup.dir,
        transport: state.backup.transport(),
        settings: &settings,
        skip_github: false,
    };
    let r = run_once(&job).await;
    audit(&state.db, &format!("backup:{trigger}"), r.is_ok()).await;
    match &r {
        Ok(rep) => tracing::info!(
            size = rep.size,
            destinations = %rep.destinations.join(","),
            pruned_local = rep.pruned_local,
            pruned_github = rep.pruned_github,
            "backup written"
        ),
        Err(f) => tracing::warn!("backup failed: {:#}", f.error),
    }
    match record(&state.db, &r).await {
        Ok((status, true)) => {
            let rules = crate::api::load_rules(state).await.ok();
            let lang = rules
                .as_ref()
                .map(|r| r.alert_lang.clone())
                .unwrap_or_default();
            let off = rules.as_ref().map(|r| r.tz_offset_min).unwrap_or(0);
            let text = alert_text(
                &lang,
                status.last_error.as_deref().unwrap_or(""),
                status.last_ok_at,
                off,
            );
            let n = crate::alert_sink::deliver(state, "SealPilot", &text).await;
            tracing::info!("backup failure alert delivered to {n} channel(s)");
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("backup status not saved: {e:#}"),
    }
    r
}

/// The next daily run (Unix ms): the first `hour:00` in the owner's zone after the later of the last attempt and
/// the moment the schedule was turned on. None while off.
pub fn next_run(settings: &Settings, status: &Status, offset_min: i32, now: i64) -> Option<i64> {
    if !settings.enabled {
        return None;
    }
    let base = status
        .last_attempt_at
        .into_iter()
        .chain(settings.enabled_at)
        .max()
        .unwrap_or(now);
    let off = offset_min as i64 * 60_000;
    let day = 86_400_000;
    let local = base + off;
    let mut t = local.div_euclid(day) * day + settings.hour.min(23) as i64 * 3_600_000;
    if t <= local {
        t += day;
    }
    Some(t - off)
}

/// The daily run. Wakes every minute (or when the settings change) and runs when due.
pub async fn run_scheduler(state: Arc<AppState>) {
    loop {
        let wait = state.backup.wake.notified();
        let _ = tokio::time::timeout(Duration::from_secs(60), wait).await;
        let (Ok(settings), Ok(status)) =
            (load_settings(&state.db).await, load_status(&state.db).await)
        else {
            continue;
        };
        let off = crate::api::load_rules(&state)
            .await
            .map(|r| r.tz_offset_min)
            .unwrap_or(0);
        if let Some(due) = next_run(&settings, &status, off, now_ms()) {
            if now_ms() >= due {
                let _ = run_recorded(&state, "daily").await;
            }
        }
    }
}

// ---- HTTP ----------------------------------------------------------------------------------------------------

async fn view(state: &AppState) -> Result<Value, ApiError> {
    let s = load_settings(&state.db).await.map_err(internal)?;
    let st = load_status(&state.db).await.map_err(internal)?;
    let off = crate::api::load_rules(state)
        .await
        .map(|r| r.tz_offset_min)
        .unwrap_or(0);
    let token = token_set(&state.db).await.map_err(internal)?;
    Ok(json!({
        "enabled": s.enabled,
        "hour": s.hour,
        "recipients": s.recipients,
        "github": s.github_repo.as_ref().filter(|r| !r.is_empty()).map(|r| json!({
            "repo": r,
            "tag": s.tag(),
        })),
        "github_token_set": token,
        "dir": state.backup.dir.display().to_string(),
        "next_run_at": next_run(&s, &st, off, now_ms()),
        "running": state.backup.running.try_lock().is_err(),
        "status": st,
    }))
}

fn internal(e: anyhow::Error) -> ApiError {
    tracing::error!("backup: {e:#}");
    ApiError::internal()
}

pub async fn get(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(view(&s).await?))
}

#[derive(Deserialize)]
pub struct PutBody {
    enabled: bool,
    #[serde(default = "default_hour")]
    hour: u8,
    #[serde(default)]
    recipients: Vec<String>,
    #[serde(default)]
    github_repo: Option<String>,
    #[serde(default)]
    github_tag: Option<String>,
    /// Write-only. Absent or empty keeps the stored one.
    #[serde(default)]
    github_token: Option<String>,
    #[serde(default)]
    clear_github_token: bool,
}

fn bad(msg: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, msg)
}

pub async fn put_settings(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<PutBody>,
) -> Result<Json<Value>, ApiError> {
    if b.hour > 23 {
        return Err(bad("hour must be 0 to 23"));
    }
    let recipients: Vec<String> = b
        .recipients
        .iter()
        .map(|r| r.trim().to_string())
        .filter(|r| !r.is_empty())
        .collect();
    archive::parse_recipients(&recipients).map_err(|e| bad(e.to_string()))?;
    if recipients.len() > 10 {
        return Err(bad("at most 10 public keys"));
    }
    if b.enabled && recipients.is_empty() {
        return Err(bad(
            "add an age public key (age1…) before turning on the daily backup",
        ));
    }
    let repo = b
        .github_repo
        .map(|r| r.trim().to_string())
        .filter(|r| !r.is_empty());
    if let Some(r) = &repo {
        if !github::valid_repo(r) {
            return Err(bad("the repository is owner/name"));
        }
    }
    let tag = b
        .github_tag
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    if let Some(t) = &tag {
        if !github::valid_tag(t) {
            return Err(bad("the release tag may use letters, digits, - _ and ."));
        }
    }
    let token = b
        .github_token
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    if let Some(t) = &token {
        if !github::valid_token(t) {
            return Err(bad("that does not look like a GitHub token"));
        }
    }
    let have_token =
        token.is_some() || (!b.clear_github_token && token_set(&s.db).await.map_err(internal)?);
    if repo.is_some() && !have_token {
        return Err(bad(
            "add a fine-grained GitHub token for the repository, or leave the repository empty",
        ));
    }
    let old = load_settings(&s.db).await.map_err(internal)?;
    let new = Settings {
        enabled: b.enabled,
        hour: b.hour,
        recipients,
        github_repo: repo,
        github_tag: tag,
        enabled_at: match (old.enabled, b.enabled) {
            (false, true) => Some(now_ms()),
            (_, true) => old.enabled_at,
            _ => None,
        },
    };
    if b.clear_github_token {
        sqlx::query("DELETE FROM settings WHERE key = ?")
            .bind(TOKEN_KEY)
            .execute(&s.db)
            .await?;
    }
    if let Some(t) = token {
        store_token(&s.db, &s.sealer, &t).await.map_err(internal)?;
    }
    put(
        &s.db,
        SETTINGS_KEY,
        &serde_json::to_string(&new).map_err(|_| ApiError::internal())?,
    )
    .await
    .map_err(internal)?;
    s.backup.wake.notify_one();
    Ok(Json(view(&s).await?))
}

pub async fn run_now(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    match run_recorded(&s, "manual").await {
        Ok(_) => Ok(Json(view(&s).await?)),
        Err(f) if f.error.to_string() == "a backup is already running" => Err(ApiError::new(
            StatusCode::CONFLICT,
            "a backup is already running",
        )),
        Err(f) => Err(ApiError::with_details(
            StatusCode::BAD_GATEWAY,
            "backup failed",
            json!({"reason": format!("{:#}", f.error), "view": view(&s).await?}),
        )),
    }
}

// ---- CLI -----------------------------------------------------------------------------------------------------

/// `sealpilot backup [--recipient age1…]… [--no-github]`.
pub async fn cli_backup(
    args: &[String],
    db: SqlitePool,
    sealer: Sealer,
    dir: PathBuf,
) -> Result<()> {
    let mut settings = load_settings(&db).await?;
    let mut skip_github = false;
    let mut extra = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--recipient" | "-r" => extra.push(
                it.next()
                    .ok_or_else(|| anyhow!("--recipient needs a public key"))?
                    .clone(),
            ),
            "--no-github" => skip_github = true,
            _ => bail!("usage: sealpilot backup [--recipient age1…]… [--no-github]   (keys from the Backups card unless --recipient is given)"),
        }
    }
    if !extra.is_empty() {
        settings.recipients = extra;
    }
    let job = Job {
        db: &db,
        sealer: &sealer,
        dir: &dir,
        transport: Arc::new(github::Reqwest::default()),
        settings: &settings,
        skip_github,
    };
    let r = run_once(&job).await;
    audit(&db, "backup:cli", r.is_ok()).await;
    let _ = record(&db, &r).await;
    let show = |rep: &Report| {
        println!("backup: {}", rep.file.display());
        println!("  size {} bytes, sha256 {}", rep.size, rep.sha256);
        println!("  destinations: {}", rep.destinations.join(", "));
        println!(
            "  pruned: {} local, {} on GitHub",
            rep.pruned_local, rep.pruned_github
        );
    };
    match r {
        Ok(rep) => {
            show(&rep);
            println!("The master key is not in the backup: keep your own copy of it.");
            Ok(())
        }
        Err(f) => {
            if let Some(p) = &f.partial {
                show(p);
            }
            Err(f.error)
        }
    }
}

pub mod restore;
pub use restore::cli_restore;

#[cfg(test)]
mod tests;
