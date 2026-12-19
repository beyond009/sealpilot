//! The plugin kernel inside the app (RFC 0001, phase P2).
//!
//! The kernel runs on the app's SQLite file (its tables have their own migrations) and is kept in
//! [`AppState::kernel`]. The app supplies the kernel's backends:
//!
//! - [`auth::SessionCheck`](crate::auth::SessionCheck): the cookie session, for `/api/p/*`;
//! - [`adapters::SealedSecrets`]: exchange account keys and the AI key, opened with [`crate::crypto::Sealer`]
//!   inside the kernel only (signing, attaching a key); plugins never see them;
//! - [`AppLabels`]: account labels, which the privacy filter strips;
//! - [`llm::AppLlmPolicy`]: the owner's AI settings, so `ctx.llm()` goes to the `llm.*` provider plugin and
//!   model service they name, with the per-feature switches, the daily limit and usage accounting;
//! - the system resolver for egress;
//! - [`stores`]: `TradeStore`, `AccountStore` and `Locale` over the app's tables and the live monitor;
//! - [`journal_store`]: notes, plans, rules, alerts and the live view (`Ctx::journal`);
//! - [`AppChannel`]: the app's notification channels as a `notify` service, until the `notify.*` plugins are
//!   wired in (see `docs/rfc/notes/notify-wiring.md`).
//!
//! [`health`] keeps the iPhone Health page and the Shortcut's old addresses in front of `health.ios-shortcut`.
//!
//! Backends that need the whole [`AppState`] reach it through a [`StateCell`], filled once the state exists. The
//! kernel starts with `autostart` off and is settled after that, so no plugin runs before the app is ready.

pub mod adapters;
pub mod api;
pub mod attest;
pub mod emit;
pub mod health;
pub mod install;
pub mod journal_store;
pub mod llm;
pub mod process;
pub mod rules_sink;
pub mod stores;
#[cfg(test)]
pub mod tests_net;
pub mod wasm;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock, Weak};

use async_trait::async_trait;
use axum::response::IntoResponse;
use sealpilot_kernel::{
    Kernel, KernelConfig, LabelSource, Notification, NotifyChannel, SystemResolver,
};
use sqlx::SqlitePool;

use crate::AppState;

/// A late reference to the app state, for kernel backends created before it.
#[derive(Clone, Default)]
pub struct StateCell(Arc<OnceLock<Weak<AppState>>>);

impl StateCell {
    pub fn set(&self, s: &Arc<AppState>) {
        let _ = self.0.set(Arc::downgrade(s));
    }

    pub fn get(&self) -> anyhow::Result<Arc<AppState>> {
        self.0
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| anyhow::anyhow!("the app is not running"))
    }
}

/// Account labels, cached for the privacy filter (which asks synchronously). Refreshed at start, when an
/// account is added or removed, and on every monitor pass.
#[derive(Default)]
pub struct AppLabels(RwLock<Vec<String>>);

impl AppLabels {
    pub async fn refresh(&self, db: &SqlitePool) {
        match sqlx::query_scalar::<_, String>("SELECT label FROM accounts")
            .fetch_all(db)
            .await
        {
            Ok(mut l) => {
                l.retain(|x| !x.trim().is_empty());
                *self.0.write().unwrap_or_else(|p| p.into_inner()) = l;
            }
            Err(e) => tracing::warn!("account labels not refreshed: {e}"),
        }
    }

    pub fn current(&self) -> Vec<String> {
        self.0.read().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

impl LabelSource for AppLabels {
    fn labels(&self) -> Vec<String> {
        self.current()
    }
}

/// Plugin state kept next to the kernel.
pub struct Plug {
    pub labels: Arc<AppLabels>,
    pub cell: StateCell,
    /// `<data dir>/plugins`.
    pub dir: PathBuf,
    pub wasm: wasm::DevPlugins,
    /// Signed packages and the marketplace.
    pub install: install::Installer,
    /// Process plugins (developer mode).
    pub process: process::Processes,
}

/// Starts the kernel on the app database, with the app's backends. Plugins start later, in [`ready`].
pub async fn start(db: &SqlitePool, data_dir: PathBuf) -> anyhow::Result<(Arc<Kernel>, Plug)> {
    let cell = StateCell::default();
    let labels = Arc::new(AppLabels::default());
    labels.refresh(db).await;
    // The model providers, the AI features and the MCP connector (built-ins, registered at link time).
    sealpilot_plugin_ai_all::link();
    // The trial period and the random-entry benchmark.
    sealpilot_plugin_trial::link();
    sealpilot_plugin_bench::link();
    // The rules engines (rules.core is the default; rules.custom runs the owner's own rules).
    link_rules();
    let mut cfg = KernelConfig::new(db.clone());
    cfg.include_builtin = true;
    cfg.auth = Arc::new(crate::auth::SessionCheck { db: db.clone() });
    cfg.secrets = Arc::new(adapters::SealedSecrets { cell: cell.clone() });
    cfg.llm_policy = Some(llm::policy(db));
    cfg.journal = Some(Arc::new(journal_store::AppJournal { cell: cell.clone() }));
    cfg.labels = labels.clone();
    cfg.resolver = Arc::new(SystemResolver);
    #[cfg(test)]
    tests_net::install(&mut cfg);
    cfg.trades = Some(Arc::new(stores::AppTrades { cell: cell.clone() }));
    cfg.accounts = Some(Arc::new(stores::AppAccounts { db: db.clone() }));
    cfg.autostart = false;
    // Plugins read the time through the kernel, so they share the app's clock.
    cfg.clock = crate::now_ms;
    let kernel = Kernel::start(cfg).await?;
    // Before any plugin applies: the Shortcut token the app kept moves into health.ios-shortcut.
    if let Err(e) = health::migrate_token(db).await {
        tracing::warn!(error = %e, "iPhone Health token not moved into its plugin");
    }
    kernel.provide::<dyn sealpilot_kernel::Locale>(
        sealpilot_kernel::DEFAULT_NAME,
        Arc::new(stores::AppLocale { cell: cell.clone() }),
    )?;
    kernel
        .provide::<dyn NotifyChannel>(APP_CHANNEL, Arc::new(AppChannel { cell: cell.clone() }))?;
    for (id, why) in kernel.rejected() {
        tracing::error!(plugin = %id, %why, "plugin refused at start");
    }
    let dir = data_dir.join("plugins");
    let wasm = wasm::DevPlugins::new(dir.join("dev"));
    let install = install::Installer::new(dir.clone());
    let process = process::Processes::default();
    Ok((
        kernel,
        Plug {
            labels,
            cell,
            dir,
            wasm,
            install,
            process,
        },
    ))
}

/// Once the state exists: point the backends at it, load installed packages (verified again), developer-mode
/// and process plugins if developer mode is on, and start every plugin that should run (enabled before, or
/// `default = "on"` and never configured).
pub async fn ready(state: &Arc<AppState>) {
    state.plug.cell.set(state);
    install::load_installed(state).await;
    if wasm::dev_mode(state).await {
        if let Err(e) = state.plug.wasm.load_all(state).await {
            tracing::warn!("developer-mode plugins: {e:#}");
        }
        process::load_all(state).await;
    }
    state.kernel.settle().await;
}

/// Labels out of a JSON value the browser or a plugin gets: string `account` fields go, and every label in
/// free text becomes `[account]`.
pub fn strip_labels(v: &mut serde_json::Value, labels: &[String]) {
    sealpilot_kernel::journal::remove_account_fields(v);
    sealpilot_kernel::journal::strip_value(v, labels);
}

/// The name of the app's own `notify` provider.
pub const APP_CHANNEL: &str = "app";

/// The app's notification channels (the `channels` table and browser push) as the kernel's `notify` service,
/// so plugins' `ctx.notify()` reaches the owner. It sends only while it is the only `notify` provider: once
/// `notify.*` plugins provide channels, they deliver and this one stands aside (and `monitor::deliver` may then
/// go through the kernel without a loop).
pub struct AppChannel {
    pub cell: StateCell,
}

#[async_trait]
impl NotifyChannel for AppChannel {
    async fn send(&self, n: &Notification) -> sealpilot_kernel::Result<()> {
        let s = self.cell.get()?;
        let others = s
            .kernel
            .services_of::<dyn NotifyChannel>()
            .iter()
            .any(|(name, _)| name != APP_CHANNEL);
        if others {
            return Ok(());
        }
        let title = if n.title.trim().is_empty() {
            "SealPilot"
        } else {
            n.title.as_str()
        };
        if crate::monitor::deliver(&s, title, &n.body).await == 0 {
            return Err(sealpilot_kernel::KernelError::Unavailable(
                "no channel accepted the message".into(),
            )
            .into());
        }
        Ok(())
    }
}

/// The MCP connector's old address, `/mcp` and `/mcp/<token>`: handed to `mcp.server`'s hook, which checks its
/// own token (the app adds no check of its own). 404 while the plugin is off.
pub async fn mcp_alias(
    axum::extract::State(s): axum::extract::State<Arc<AppState>>,
    path: Option<axum::extract::Path<String>>,
    req: axum::extract::Request,
) -> axum::response::Response {
    let p = match path {
        Some(axum::extract::Path(t)) => format!("/{t}"),
        None => "/".to_string(),
    };
    let Ok(uri) = p.parse::<axum::http::Uri>() else {
        return (axum::http::StatusCode::NOT_FOUND, "no such address").into_response();
    };
    // A fresh request: the app router's extensions (its path parameters) must not reach the plugin's router.
    let (parts, body) = req.into_parts();
    let mut fresh = axum::extract::Request::new(body);
    *fresh.method_mut() = parts.method;
    *fresh.uri_mut() = uri;
    *fresh.headers_mut() = parts.headers;
    s.kernel.call_hook(MCP_PLUGIN, fresh).await
}

pub const MCP_PLUGIN: &str = "mcp.server";

/// The AI note for the daily report: the `daily-note` service (`ai.daily`), or None when it is off or fails.
pub async fn daily_note(s: &AppState, now: i64) -> Option<String> {
    let svc = s.kernel.service::<dyn sealpilot_kernel::DailyNote>()?;
    svc.note(now).await
}

pub const TRIAL_PLUGIN: &str = "sealpilot.trial";

/// The trial page's old address, `/api/trial...`: the same request (session cookie included) handed to
/// `sealpilot.trial`'s routes at `/api/p/sealpilot.trial/trial...`, which check the session as before. 404 while
/// the plugin is off.
pub async fn trial_alias(
    axum::extract::State(s): axum::extract::State<Arc<AppState>>,
    req: axum::extract::Request,
) -> axum::response::Response {
    use tower::ServiceExt;
    let (mut parts, body) = req.into_parts();
    // Nested under /api, so the path here starts at /trial.
    let path = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/trial");
    let rest = path.strip_prefix("/api").unwrap_or(path);
    let Ok(uri) = format!("/api/p/{TRIAL_PLUGIN}{rest}").parse::<axum::http::Uri>() else {
        return (axum::http::StatusCode::NOT_FOUND, "no such address").into_response();
    };
    parts.uri = uri;
    let mut fresh = axum::extract::Request::new(body);
    *fresh.method_mut() = parts.method;
    *fresh.uri_mut() = parts.uri;
    *fresh.headers_mut() = parts.headers;
    match s.kernel.router().oneshot(fresh).await {
        Ok(r) => r,
        Err(e) => match e {},
    }
}

/// Makes sure the rules plugins are linked, so their `BUILTIN` entries exist.
pub fn link_rules() -> usize {
    let c: [fn() -> Box<dyn sealpilot_kernel::Plugin>; 2] = [
        sealpilot_plugin_rules_core::plugin,
        sealpilot_plugin_rules_custom::plugin,
    ];
    std::hint::black_box(c).len()
}

/// `GET /api/rules/engines`: the running rules engines (plugin ids). Empty: no rule is checked, and the Live
/// and Rules pages say so.
pub async fn rule_engines(
    _: crate::auth::Authed,
    axum::extract::State(s): axum::extract::State<Arc<AppState>>,
) -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({
        "active": sealpilot_kernel::rules::active_engines(&s.kernel),
    }))
}
