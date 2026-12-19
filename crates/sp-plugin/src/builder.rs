//! `sp-plugin build` and `sp-plugin reproduce`.
//!
//! A build is reproducible when the same source, toolchain and `Cargo.lock`
//! give the same bytes on any machine. `build` therefore:
//! - requires `rust-toolchain.toml` pinned to an exact version (rustup then
//!   installs and uses exactly that toolchain);
//! - builds with `--locked --release --target wasm32-unknown-unknown`;
//! - replaces RUSTFLAGS with path remapping (`<src>` → `/build`, `$CARGO_HOME`
//!   → `/cargo`, `$RUSTUP_HOME` → `/rustup`) and `-C debuginfo=0`, so checkout paths do not leak into the
//!   binary, and sets `SOURCE_DATE_EPOCH=0` and `CARGO_INCREMENTAL=0`;
//! - wraps the core module into a component with wit-component (feature
//!   `wasm`, byte-identical to `sp-wasm componentize`) or `wasm-tools component
//!   new` (no WASI adapter: plugins import only `sealpilot:plugin`).

use crate::lint;
use crate::manifest::Profile;
use crate::spx::{self, Files, PackOptions};
use anyhow::{anyhow, bail, ensure, Context, Result};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

pub const TARGET: &str = "wasm32-unknown-unknown";

#[derive(Debug, Clone)]
pub struct BuildOptions {
    pub offline: bool,
    pub skip_client: bool,
    pub wasm_tools: String,
    pub out: Option<PathBuf>,
    pub jobs: Option<u32>,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            offline: false,
            skip_client: false,
            wasm_tools: "wasm-tools".into(),
            out: None,
            jobs: None,
        }
    }
}

fn cargo_home() -> PathBuf {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))
        .unwrap_or_else(|| PathBuf::from("/nonexistent-cargo-home"))
}

fn rustup_home() -> PathBuf {
    std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".rustup")))
        .unwrap_or_else(|| PathBuf::from("/nonexistent-rustup-home"))
}

/// RUSTFLAGS for reproducible builds, `\x1f`-separated (CARGO_ENCODED_RUSTFLAGS).
pub fn encoded_rustflags(src: &Path, cargo_home: &Path) -> String {
    [
        format!("--remap-path-prefix={}=/build", src.display()),
        format!("--remap-path-prefix={}=/cargo", cargo_home.display()),
        format!("--remap-path-prefix={}=/rustup", rustup_home().display()),
        "-Cdebuginfo=0".to_string(),
    ]
    .join("\x1f")
}

fn run(cmd: &mut Command, what: &str) -> Result<()> {
    let status = cmd.status().with_context(|| format!("running {what}"))?;
    ensure!(status.success(), "{what} failed ({status})");
    Ok(())
}

/// Build the plugin in `dir`; returns the path of the component.
pub fn build(dir: &Path, opts: &BuildOptions) -> Result<PathBuf> {
    let dir = dir
        .canonicalize()
        .with_context(|| format!("{}", dir.display()))?;

    // Toolchain pin and lockfile, as lint checks them.
    let mut files = Files::new();
    for f in [
        "rust-toolchain.toml",
        "rust-toolchain",
        "Cargo.lock",
        "Cargo.toml",
        "plugin.toml",
    ] {
        if let Ok(b) = std::fs::read(dir.join(f)) {
            files.insert(f.to_string(), b);
        }
    }
    let diags = lint::lint_files(&files, lint::Origin::Source, Profile::default());
    let fatal = |code: &str| {
        code.starts_with("build/") || code == "manifest/missing" || code == "manifest/schema"
    };
    if let Some(d) = diags.iter().find(|d| d.is_error() && fatal(d.code)) {
        bail!("{d}");
    }

    let home = cargo_home();
    let mut cmd = Command::new("cargo");
    cmd.current_dir(&dir)
        .args(["build", "--release", "--locked", "--target", TARGET])
        .arg("--message-format=json-render-diagnostics")
        .env_remove("RUSTFLAGS")
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("CARGO_BUILD_RUSTFLAGS")
        .env("CARGO_ENCODED_RUSTFLAGS", encoded_rustflags(&dir, &home))
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .env("CARGO_INCREMENTAL", "0")
        .env("SOURCE_DATE_EPOCH", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if opts.offline {
        cmd.arg("--offline");
    }
    if let Some(j) = opts.jobs {
        cmd.arg("-j").arg(j.to_string());
    }
    let out = cmd
        .output()
        .context("running cargo (is rustup installed?)")?;
    ensure!(out.status.success(), "cargo build failed ({})", out.status);

    let mut artifacts = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v["reason"] != "compiler-artifact" {
            continue;
        }
        let is_cdylib = v["target"]["kind"]
            .as_array()
            .is_some_and(|k| k.iter().any(|x| x == "cdylib"));
        if !is_cdylib {
            continue;
        }
        for f in v["filenames"].as_array().into_iter().flatten() {
            if let Some(f) = f.as_str().filter(|f| f.ends_with(".wasm")) {
                artifacts.push(PathBuf::from(f));
            }
        }
    }
    let core = match artifacts.as_slice() {
        [one] => one.clone(),
        [] => bail!("cargo produced no .wasm cdylib; set [lib] crate-type = [\"cdylib\"]"),
        many => bail!("cargo produced several .wasm cdylibs: {many:?}"),
    };

    let out_path = opts
        .out
        .clone()
        .unwrap_or_else(|| spx::built_wasm_path(&dir));
    if let Some(p) = out_path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let bytes = std::fs::read(&core)?;
    ensure!(
        bytes.starts_with(b"\0asm"),
        "{} is not WebAssembly",
        core.display()
    );
    if bytes[4..8] == [1, 0, 0, 0] {
        componentize(&bytes, &out_path, &opts.wasm_tools)?;
    } else {
        std::fs::copy(&core, &out_path)?;
    }

    if !opts.skip_client {
        build_client(&dir)?;
    }
    Ok(out_path)
}

/// Wrap a core module into a component (no WASI adapter).
#[cfg(feature = "wasm")]
fn componentize(module: &[u8], out: &Path, _wasm_tools: &str) -> Result<()> {
    let component = wit_component::ComponentEncoder::default()
        .validate(true)
        .module(module)
        .and_then(|e| e.encode())
        .map_err(|e| anyhow!("cannot componentize: {e:#}"))?;
    std::fs::write(out, component)?;
    Ok(())
}

#[cfg(not(feature = "wasm"))]
fn componentize(module: &[u8], out: &Path, wasm_tools: &str) -> Result<()> {
    let tmp = tempfile::NamedTempFile::new()?;
    std::fs::write(tmp.path(), module)?;
    run(
        Command::new(wasm_tools)
            .args(["component", "new"])
            .arg(tmp.path())
            .arg("-o")
            .arg(out),
        "wasm-tools component new",
    )
}

/// Build `client/` with npm when it has a package.json: `npm ci --ignore-scripts`
/// then `npm run build`, which must write `client/dist/index.js`.
///
/// Without `client/package-lock.json` (a fresh `sp-plugin new --client`),
/// `npm install --ignore-scripts` runs first and creates it; the lockfile must
/// then be committed, because the marketplace builds the bundle with `npm ci`.
pub fn build_client(dir: &Path) -> Result<()> {
    let client = dir.join("client");
    if !client.join("package.json").is_file() {
        return Ok(());
    }
    let npm = |args: &[&str], what: &str| {
        run(
            Command::new("npm")
                .current_dir(&client)
                .args(args)
                .env("SOURCE_DATE_EPOCH", "0"),
            what,
        )
        .map_err(|e| {
            if e.chain().any(|c| {
                c.downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
            }) {
                anyhow!("npm not found: install Node.js and npm, or pass --skip-client")
            } else {
                e
            }
        })
    };
    if client.join("package-lock.json").is_file() {
        npm(
            &["ci", "--ignore-scripts", "--no-audit", "--no-fund"],
            "npm ci",
        )?;
    } else {
        eprintln!(
            "client/package-lock.json not found: running `npm install` to create it.\n\
             Commit client/package-lock.json: the marketplace builds the bundle with `npm ci`."
        );
        npm(
            &["install", "--ignore-scripts", "--no-audit", "--no-fund"],
            "npm install",
        )?;
        ensure!(
            client.join("package-lock.json").is_file(),
            "npm install did not write client/package-lock.json"
        );
    }
    npm(&["run", "build"], "npm run build")?;
    ensure!(
        client.join("dist").join("index.js").is_file(),
        "npm run build did not write client/dist/index.js"
    );
    Ok(())
}

static COMMIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[0-9a-f]{40}|[0-9a-f]{64})$").unwrap());

fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.current_dir(dir).env("GIT_TERMINAL_PROMPT", "0").args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "protocol.file.allow=never",
        "-c",
        "advice.detachedHead=false",
    ]);
    c
}

/// Fetch exactly `commit` from `repo` into `dest` (no submodules, no hooks).
pub fn checkout(repo: &str, commit: &str, dest: &Path) -> Result<()> {
    ensure!(
        COMMIT_RE.is_match(commit),
        "commit must be a full lower-case SHA"
    );
    ensure!(repo.starts_with("https://"), "repo must be an https URL");
    std::fs::create_dir_all(dest)?;
    run(git(dest).args(["init", "-q"]), "git init")?;
    run(
        git(dest).args(["fetch", "-q", "--depth", "1", "--no-tags", repo, commit]),
        "git fetch",
    )?;
    run(
        git(dest).args(["checkout", "-q", "--detach", "FETCH_HEAD"]),
        "git checkout",
    )?;
    let out = git(dest).args(["rev-parse", "HEAD"]).output()?;
    let head = String::from_utf8_lossy(&out.stdout).trim().to_string();
    ensure!(head == commit, "checked out {head}, expected {commit}");
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ReproReport {
    pub expected_sha256: String,
    pub actual_sha256: String,
    pub matches: bool,
    /// Entries whose contents differ, or that exist on one side only.
    pub differing_entries: Vec<String>,
    pub rebuilt: PathBuf,
}

/// Compare two packages entry by entry.
pub fn compare(expected: &[u8], actual: &[u8]) -> Result<Vec<String>> {
    let a = spx::read_zip(expected)?;
    let b = spx::read_zip(actual)?;
    let mut out = Vec::new();
    for (k, v) in &a {
        match b.get(k) {
            Some(w) if w == v => {}
            Some(_) => out.push(format!("~ {k}")),
            None => out.push(format!("- {k}")),
        }
    }
    for k in b.keys() {
        if !a.contains_key(k) {
            out.push(format!("+ {k}"));
        }
    }
    Ok(out)
}

/// Clone `repo` at `commit`, build, pack, and compare with `expected_spx`.
pub fn reproduce(
    repo: &str,
    commit: &str,
    expected_spx: &Path,
    work: &Path,
    opts: &BuildOptions,
) -> Result<ReproReport> {
    let expected =
        std::fs::read(expected_spx).with_context(|| expected_spx.display().to_string())?;
    let src = work.join("src");
    ensure!(!src.exists(), "{} already exists", src.display());
    checkout(repo, commit, &src)?;
    let wasm = build(&src, opts)?;
    let (m, bytes) = spx::pack(
        &src,
        &PackOptions {
            wasm: Some(wasm),
            client_dist: None,
        },
    )?;
    let rebuilt = work.join(spx::file_name(&m.id, &m.version));
    std::fs::write(&rebuilt, &bytes)?;
    let differing_entries = compare(&expected, &bytes).map_err(|e| anyhow!("comparing: {e}"))?;
    let expected_sha256 = spx::sha256_hex(&expected);
    let actual_sha256 = spx::sha256_hex(&bytes);
    Ok(ReproReport {
        matches: expected_sha256 == actual_sha256,
        expected_sha256,
        actual_sha256,
        differing_entries,
        rebuilt,
    })
}
