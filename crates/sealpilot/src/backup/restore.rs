//! `sealpilot restore --from <file> --identity <age key file> [--force] [--verify-only]`.
//!
//! 1. The file against its sidecar (`<file>.json`): size and sha256. Without a sidecar, age's authentication
//!    and the manifest's sha256 of the database still catch a damaged or tampered file.
//! 2. Decrypt into a temporary folder; the database's sha256 against the manifest.
//! 3. `PRAGMA integrity_check`, then the row counts against the manifest.
//! 4. `--verify-only` stops here and changes nothing.
//! 5. An existing database is replaced only with `--force` (stop the server first); it is kept beside as
//!    `sealpilot.db.pre-restore-<UTC time>`.
//! 6. Migrations (app, then kernel) bring the restored database up to this version.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};

use super::archive;

#[derive(Debug)]
pub struct Restored {
    pub manifest: archive::Manifest,
    pub sidecar_checked: bool,
    /// Where the database was replaced (None for `--verify-only`).
    pub target: Option<PathBuf>,
    /// The database that was there before, kept.
    pub kept: Option<PathBuf>,
    /// The app schema after migrations.
    pub schema_after: Option<i64>,
}

/// The newest app migration this binary knows.
fn known_schema() -> i64 {
    sqlx::migrate!("./migrations")
        .iter()
        .map(|m| m.version)
        .max()
        .unwrap_or(0)
}

/// Checks `file` and, unless `verify_only`, restores it to `target`.
pub async fn restore(
    file: &Path,
    identity: &Path,
    target: &Path,
    force: bool,
    verify_only: bool,
) -> Result<Restored> {
    let identities = archive::load_identities(identity)?;
    if !file.is_file() {
        bail!("{} is not a file", file.display());
    }
    if !verify_only && target.exists() && !force {
        bail!(
            "{} exists: stop the server, then run again with --force to replace it (the current one is kept beside it)",
            target.display()
        );
    }
    let sidecar_checked = {
        let f = file.to_path_buf();
        tokio::task::spawn_blocking(move || archive::check_sidecar(&f)).await??
    };
    let tmp = if verify_only {
        tempfile::Builder::new()
            .prefix("sealpilot-verify-")
            .tempdir()?
    } else {
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(parent)?;
        tempfile::Builder::new()
            .prefix(".restore-")
            .tempdir_in(parent)?
    };
    let manifest = {
        let (f, d) = (file.to_path_buf(), tmp.path().to_path_buf());
        tokio::task::spawn_blocking(move || archive::unpack(&f, &identities, &d))
            .await
            .map_err(|e| anyhow!("restore task: {e}"))??
    };
    let db = tmp.path().join(archive::DB_NAME);
    archive::verify_db(&db, &manifest).await?;
    if manifest.schema > known_schema() {
        bail!(
            "the backup's schema {} is newer than this SealPilot knows ({}): restore with the version that made it ({}) or newer",
            manifest.schema,
            known_schema(),
            manifest.app_version
        );
    }
    if verify_only {
        return Ok(Restored {
            manifest,
            sidecar_checked,
            target: None,
            kept: None,
            schema_after: None,
        });
    }
    let mut kept = None;
    if target.exists() {
        let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
        let k = PathBuf::from(format!("{}.pre-restore-{stamp}", target.display()));
        std::fs::rename(target, &k).with_context(|| format!("move {} aside", target.display()))?;
        // The old database's WAL belongs to it, not to the restored file.
        for ext in ["-wal", "-shm"] {
            let side = PathBuf::from(format!("{}{ext}", target.display()));
            if side.exists() {
                std::fs::rename(&side, format!("{}{ext}", k.display()))?;
            }
        }
        kept = Some(k);
    }
    std::fs::rename(&db, target)
        .with_context(|| format!("move the restored database to {}", target.display()))?;
    drop(tmp);
    let pool = crate::open_db(target)
        .await
        .context("run migrations on the restored database")?;
    let mut cfg = sealpilot_kernel::KernelConfig::new(pool.clone());
    cfg.include_builtin = false;
    cfg.autostart = false;
    let kernel = sealpilot_kernel::Kernel::start(cfg)
        .await
        .context("run kernel migrations on the restored database")?;
    kernel.shutdown().await;
    let schema_after: Option<i64> = sqlx::query_scalar("SELECT MAX(version) FROM _sqlx_migrations")
        .fetch_one(&pool)
        .await?;
    pool.close().await;
    Ok(Restored {
        manifest,
        sidecar_checked,
        target: Some(target.to_path_buf()),
        kept,
        schema_after,
    })
}

const USAGE: &str =
    "usage: sealpilot restore --from <backup file> --identity <age key file> [--verify-only] [--force]";

/// The `restore` subcommand; `target` is `<data dir>/sealpilot.db`.
pub async fn cli_restore(args: &[String], target: &Path) -> Result<()> {
    let (mut from, mut identity, mut force, mut verify_only) = (None, None, false, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--from" => from = it.next().map(PathBuf::from),
            "--identity" | "-i" => identity = it.next().map(PathBuf::from),
            "--force" => force = true,
            "--verify-only" => verify_only = true,
            _ => bail!(USAGE),
        }
    }
    let (Some(from), Some(identity)) = (from, identity) else {
        bail!(USAGE);
    };
    let r = restore(&from, &identity, target, force, verify_only).await?;
    let m = &r.manifest;
    println!(
        "backup made {} by SealPilot {} (schema {})",
        m.created, m.app_version, m.schema
    );
    println!(
        "  checks passed: {}age authentication, database sha256, integrity check, row counts of {} tables ({} rows)",
        if r.sidecar_checked { "file sha256, " } else { "" },
        m.tables.len(),
        m.tables.values().sum::<i64>()
    );
    if !r.sidecar_checked {
        println!(
            "  (no {}{} beside the file: its own sha256 was not checked)",
            from.display(),
            archive::SIDECAR_EXT
        );
    }
    match &r.target {
        None => println!("verify only: nothing was changed"),
        Some(t) => {
            println!("restored to {}", t.display());
            if let Some(k) = &r.kept {
                println!("  the previous database is kept as {}", k.display());
            }
            if let Some(s) = r.schema_after {
                println!("  migrations run: schema {} -> {s}", m.schema);
            }
            println!("Start the server with the SAME master key as before: stored API keys are sealed with it.");
        }
    }
    Ok(())
}
