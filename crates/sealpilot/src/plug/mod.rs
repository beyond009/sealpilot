//! The plugin kernel inside the app (RFC 0001, phase P2).
//!
//! The kernel runs on the app's SQLite file (its tables have their own migrations) and is kept in
//! [`AppState::kernel`]. The app supplies the kernel's backends:
//!
//! - [`auth::SessionCheck`](crate::auth::SessionCheck): the cookie session, for `/api/p/*`;
//! - [`adapters::SealedSecrets`]: exchange account keys and the AI key, opened with [`crate::crypto::Sealer`]
//!   inside the kernel only (signing, attaching a key); plugins never see them;
//! - [`AppLabels`]: account labels, which the privacy filter strips;
//! - [`adapters::AppLlm`]: the configured model through `crates/ai`, so `ctx.llm()` follows the AI settings;
//! - the system resolver for egress;
//! - [`stores`]: `TradeStore`, `AccountStore` and `Locale` over the app's tables and the live monitor.
//!
//! Backends that need the whole [`AppState`] reach it through a [`StateCell`], filled once the state exists. The
//! kernel starts with `autostart` off and is settled after that, so no plugin runs before the app is ready.

pub mod adapters;
pub mod api;
pub mod attest;
pub mod emit;
pub mod install;
pub mod process;
pub mod stores;
pub mod wasm;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock, Weak};

use sealpilot_kernel::{Kernel, KernelConfig, LabelSource, SystemResolver};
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
    let mut cfg = KernelConfig::new(db.clone());
    cfg.include_builtin = true;
    cfg.auth = Arc::new(crate::auth::SessionCheck { db: db.clone() });
    cfg.secrets = Arc::new(adapters::SealedSecrets { cell: cell.clone() });
    cfg.llm = Some(Arc::new(adapters::AppLlm { cell: cell.clone() }));
    cfg.labels = labels.clone();
    cfg.resolver = Arc::new(SystemResolver);
    cfg.trades = Some(Arc::new(stores::AppTrades { cell: cell.clone() }));
    cfg.accounts = Some(Arc::new(stores::AppAccounts { db: db.clone() }));
    cfg.autostart = false;
    let kernel = Kernel::start(cfg).await?;
    kernel.provide::<dyn sealpilot_kernel::Locale>(
        sealpilot_kernel::DEFAULT_NAME,
        Arc::new(stores::AppLocale { cell: cell.clone() }),
    )?;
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
