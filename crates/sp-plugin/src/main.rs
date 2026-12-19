//! `sp-plugin` command line. See `sp-plugin --help` and `crates/sp-plugin/README.md`.

use anyhow::{anyhow, bail, ensure, Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use sp_plugin::diag::{self, Format};
use sp_plugin::manifest::{self, Manifest, Profile};
use sp_plugin::sign::{self, PublicKey, SecretKey};
use sp_plugin::{builder, diff, entry, harness, index, inspect, lint, scaffold, spx, verify};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "sp-plugin",
    version,
    about = "Build, check, pack and sign SealPilot plugins"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Scaffold a WASM plugin project.
    New {
        /// Plugin id, e.g. acme.heatmap.
        id: String,
        #[arg(long, value_parser = clap::builder::PossibleValuesParser::new(manifest::WORLDS))]
        world: String,
        /// Target directory (default: the id with dots replaced by dashes).
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Add a browser part (client/).
        #[arg(long)]
        client: bool,
        /// Add [storage] and a first migration.
        #[arg(long)]
        storage: bool,
        #[arg(long, default_value = "MIT")]
        license: String,
        #[arg(long)]
        repository: Option<String>,
        /// Allow reserved id prefixes (official plugins only).
        #[arg(long)]
        official: bool,
        /// Take the guest SDK from a local SealPilot checkout (the repository root or
        /// crates/plugin-guest) instead of GitHub. For development only: switch back to
        /// the git dependency before publishing.
        #[arg(long, value_name = "DIR")]
        sdk_path: Option<PathBuf>,
    },
    /// Static checks on a plugin directory, plugin.toml or .spx.
    Lint {
        path: PathBuf,
        #[arg(long)]
        official: bool,
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
        /// Fail on warnings too.
        #[arg(long)]
        deny_warnings: bool,
    },
    /// Build the component reproducibly (pinned toolchain, remapped paths).
    Build {
        #[arg(default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        offline: bool,
        /// Do not run npm for client/.
        #[arg(long)]
        skip_client: bool,
        #[arg(long, default_value = "wasm-tools")]
        wasm_tools: String,
        #[arg(short, long)]
        out: Option<PathBuf>,
        #[arg(short, long)]
        jobs: Option<u32>,
    },
    /// Import allowlist, disabled proposals and size cap for a component (or .spx).
    Inspect {
        path: PathBuf,
        /// Cross-check imports and URLs against this manifest (default: the .spx's own).
        #[arg(long)]
        manifest: Option<PathBuf>,
        #[arg(long, default_value_t = spx::MAX_WASM_BYTES)]
        max_bytes: usize,
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// Pack a plugin directory into a deterministic .spx.
    Pack {
        dir: PathBuf,
        #[arg(short, long)]
        out: PathBuf,
        #[arg(long)]
        wasm: Option<PathBuf>,
        #[arg(long)]
        client_dist: Option<PathBuf>,
    },
    /// Generate an ed25519 key pair in minisign format (<out>.key, <out>.pub).
    Keygen {
        #[arg(short, long)]
        out: PathBuf,
        #[arg(long)]
        force: bool,
    },
    /// Sign a file (.spx, index.json, revoked.json) → <file>.minisig.
    Sign {
        file: PathBuf,
        #[command(flatten)]
        key: KeyArgs,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Verify a file against its .minisig and a public key.
    Verify {
        file: PathBuf,
        /// Public key file, or its base64 line (RW…).
        #[arg(long)]
        pubkey: String,
        /// Signature file (default: <file>.minisig).
        #[arg(long)]
        sig: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Permission diff with risk labels. Exit 0: nothing widened; 10: widened;
    /// 11: widened with a high-risk permission.
    DiffPerms {
        /// Old plugin.toml or .spx, or `none` for a first listing.
        old: String,
        /// New plugin.toml or .spx.
        new: PathBuf,
        #[arg(long, value_enum, default_value_t = DiffFormat::Text)]
        format: DiffFormat,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Marketplace index.
    #[command(subcommand)]
    Index(IndexCmd),
    /// Revocation list.
    #[command(subcommand)]
    Revoke(RevokeCmd),
    /// Marketplace entries (plugins/<id>.toml).
    #[command(subcommand)]
    Entry(EntryCmd),
    /// Fetch exactly one commit of a repository (no hooks, no submodules).
    Fetch {
        repo: String,
        commit: String,
        dest: PathBuf,
    },
    /// Clone a repo at a commit, build, pack, and compare with a given .spx.
    Reproduce {
        repo: String,
        commit: String,
        #[arg(long)]
        spx: PathBuf,
        /// Work directory (default: a temporary directory, removed afterwards).
        #[arg(long)]
        work: Option<PathBuf>,
        #[arg(long, default_value = "wasm-tools")]
        wasm_tools: String,
        #[arg(short, long)]
        jobs: Option<u32>,
    },
    /// Hostile-behaviour suite and privacy probe on the WASM host (needs the
    /// `wasm` feature; exits 3 without it). Exit 0: passed; 1: a failure.
    Test {
        spx: PathBuf,
        #[arg(long, value_enum, default_value_t = harness::Suite::All)]
        suite: harness::Suite,
        /// Extra input to try on every input-taking export (repeatable).
        #[arg(long = "input")]
        inputs: Vec<String>,
        /// Configuration passed to `init` (JSON).
        #[arg(long)]
        config: Option<String>,
        /// Print the reports as JSON on stdout.
        #[arg(long)]
        json: bool,
        #[arg(long)]
        allow_missing_harness: bool,
    },
}

#[derive(Args)]
#[group(required = true, multiple = false)]
struct KeyArgs {
    /// Secret key file (minisign format, unencrypted).
    #[arg(long)]
    key: Option<PathBuf>,
    /// Read the secret key from this environment variable instead of a file.
    #[arg(long)]
    key_env: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
enum DiffFormat {
    Text,
    Markdown,
    Json,
}

#[derive(Subcommand)]
enum IndexCmd {
    /// Build index.json from a directory of .spx files.
    Build {
        dir: PathBuf,
        /// Package URL prefix or template ({id} {version} {file} {tag} {sha256}).
        #[arg(long)]
        base_url: String,
        /// Attestation URL template (same placeholders).
        #[arg(long)]
        attestation_url: Option<String>,
        /// Marketplace plugins/ directory (commit, category; delisting).
        #[arg(long)]
        entries: Option<PathBuf>,
        /// Currently published index.json to merge with.
        #[arg(long, requires = "pubkey")]
        previous: Option<PathBuf>,
        /// Signature of --previous (default: <previous>.minisig).
        #[arg(long)]
        previous_sig: Option<PathBuf>,
        /// Marketplace public key, to verify --previous.
        #[arg(long)]
        pubkey: Option<String>,
        #[arg(long)]
        published_at: Option<String>,
        #[arg(long)]
        generated_at: Option<String>,
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Sign index.json / revoked.json → <file>.minisig.
    Sign {
        files: Vec<PathBuf>,
        #[command(flatten)]
        key: KeyArgs,
    },
}

#[derive(Subcommand)]
enum RevokeCmd {
    /// Add a revocation (creates the file when missing). Re-sign afterwards.
    Add {
        file: PathBuf,
        #[arg(long)]
        id: String,
        /// Version to revoke (repeatable); default: every version.
        #[arg(long = "version")]
        versions: Vec<String>,
        /// Revoke only packages with this sha256 (repeatable).
        #[arg(long = "sha256")]
        sha256: Vec<String>,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        at: Option<String>,
    },
    /// Create an empty revocation list (refuses to overwrite).
    Init {
        file: PathBuf,
        #[arg(long)]
        at: Option<String>,
    },
    /// Exit 4 when the package is revoked.
    Check { file: PathBuf, spx: PathBuf },
}

#[derive(Subcommand)]
enum EntryCmd {
    /// Print one field of a (valid) entry: repo, commit, version, category or id.
    Get { entry: PathBuf, field: String },
    /// Lint entries; with --manifest, also check the manifest at the pinned commit.
    Lint {
        entries: Vec<PathBuf>,
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Check table-prefix collisions against every entry in this directory.
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
        #[arg(long)]
        official: bool,
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn read_text(p: &Path) -> Result<String> {
    std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))
}

fn load_secret(k: &KeyArgs) -> Result<SecretKey> {
    let text = match (&k.key, &k.key_env) {
        (Some(p), _) => read_text(p)?,
        (None, Some(var)) => {
            std::env::var(var).with_context(|| format!("environment variable {var} is not set"))?
        }
        _ => bail!("--key or --key-env is required"),
    };
    SecretKey::from_minisign(&text)
}

fn load_public(s: &str) -> Result<PublicKey> {
    let p = Path::new(s);
    let text = if p.is_file() {
        read_text(p)?
    } else {
        s.to_string()
    };
    PublicKey::from_minisign(&text).context("public key")
}

fn sig_path(file: &Path) -> PathBuf {
    let mut s = file.as_os_str().to_owned();
    s.push(".minisig");
    PathBuf::from(s)
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn timestamp() -> String {
    std::env::var("SOURCE_DATE_EPOCH").unwrap_or_else(|_| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs().to_string())
            .unwrap_or_else(|_| "0".into())
    })
}

/// Sign a file; packages get id and version in the trusted comment.
fn sign_file(file: &Path, sk: &SecretKey, out: Option<&Path>) -> Result<PathBuf> {
    let data = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    let sha = spx::sha256_hex(&data);
    let name = file_name(file);
    let ts = timestamp();
    let tc = if name.ends_with(".spx") {
        let p = spx::open_bytes(&data).with_context(|| file.display().to_string())?;
        sign::trusted_comment(&[
            ("timestamp", &ts),
            ("file", &name),
            ("sha256", &sha),
            ("id", &p.manifest.id),
            ("version", &p.manifest.version),
        ])?
    } else {
        sign::trusted_comment(&[("timestamp", &ts), ("file", &name), ("sha256", &sha)])?
    };
    let sig = sk.sign(
        &data,
        &tc,
        &format!(
            "signature from sp-plugin secret key {}",
            sign::key_id_hex(&sk.key_id)
        ),
    )?;
    let out = out.map(Path::to_path_buf).unwrap_or_else(|| sig_path(file));
    std::fs::write(&out, sig.to_minisign()).with_context(|| out.display().to_string())?;
    Ok(out)
}

#[derive(serde::Serialize)]
struct VerifyReport {
    file: String,
    sha256: String,
    key_id: String,
    trusted_comment: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    warnings: Vec<String>,
}

fn verify_file(file: &Path, pk: &PublicKey, sig: Option<&Path>) -> Result<VerifyReport> {
    let data = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    let sp = sig.map(Path::to_path_buf).unwrap_or_else(|| sig_path(file));
    let keys = [verify::TrustedKey {
        name: "given key".into(),
        key: pk.clone(),
        official: false,
    }];
    // The same check the app runs before installing (sp_plugin::verify).
    let (s, _) = verify::verify_signature(&data, &read_text(&sp)?, &keys)
        .map_err(|e| anyhow!("{}: {e}", sp.display()))?;
    let sha = spx::sha256_hex(&data);
    let f = s.trusted_fields();
    let mut warnings = Vec::new();
    if let Some(n) = f.get("file") {
        if *n != file_name(file) {
            warnings.push(format!("signed as `{n}`, verifying `{}`", file_name(file)));
        }
    }
    let (mut id, mut version) = (None, None);
    if file_name(file).ends_with(".spx") || f.contains_key("id") {
        let p = spx::open_bytes(&data).with_context(|| file.display().to_string())?;
        verify::check_package_comment(&s, &p).map_err(|e| anyhow!("{e}"))?;
        id = Some(p.manifest.id);
        version = Some(p.manifest.version);
    }
    Ok(VerifyReport {
        file: file.display().to_string(),
        sha256: sha,
        key_id: sign::key_id_hex(&s.key_id),
        trusted_comment: s.trusted_comment,
        id,
        version,
        warnings,
    })
}

/// A manifest from a plugin.toml, a plugin directory or an .spx.
fn load_manifest(p: &Path) -> Result<(Manifest, String)> {
    if p.extension().and_then(|e| e.to_str()) == Some("spx") {
        let s = spx::open(p)?;
        return Ok((s.manifest, s.manifest_text));
    }
    let path = if p.is_dir() {
        p.join("plugin.toml")
    } else {
        p.to_path_buf()
    };
    let text = read_text(&path)?;
    if text.trim().is_empty() {
        bail!("{} is empty", path.display());
    }
    let m = manifest::parse(&text).map_err(|e| anyhow!("{}: {e}", path.display()))?;
    Ok((m, text))
}

fn emit(diags: &[diag::Diagnostic], format: Format) {
    print!("{}", diag::render(diags, format));
}

fn run(cli: Cli) -> Result<i32> {
    match cli.cmd {
        Cmd::New {
            id,
            world,
            dir,
            client,
            storage,
            license,
            repository,
            official,
            sdk_path,
        } => {
            let local_sdk = sdk_path.is_some();
            let d = scaffold::create(&scaffold::NewOptions {
                id,
                world,
                dir,
                client,
                storage,
                license,
                repository,
                official,
                sdk_path,
            })?;
            println!("created {}", d.display());
            println!(
                "next: cd {} && cargo generate-lockfile && sp-plugin build . && sp-plugin lint .",
                d.display()
            );
            if client {
                println!(
                    "      the first build creates client/package-lock.json with npm install; commit it"
                );
            }
            if local_sdk {
                println!(
                    "note: the guest SDK is a local path; switch to the git dependency before publishing"
                );
            }
            Ok(0)
        }
        Cmd::Lint {
            path,
            official,
            format,
            deny_warnings,
        } => {
            let d = lint::lint_path(&path, Profile { official })?;
            emit(&d, format);
            let fail = diag::has_errors(&d) || (deny_warnings && !d.is_empty());
            Ok(i32::from(fail))
        }
        Cmd::Build {
            dir,
            offline,
            skip_client,
            wasm_tools,
            out,
            jobs,
        } => {
            let p = builder::build(
                &dir,
                &builder::BuildOptions {
                    offline,
                    skip_client,
                    wasm_tools,
                    out,
                    jobs,
                },
            )?;
            let bytes = std::fs::read(&p)?;
            println!("{}  {}", spx::sha256_hex(&bytes), p.display());
            Ok(0)
        }
        Cmd::Inspect {
            path,
            manifest: mpath,
            max_bytes,
            format,
        } => {
            let (wasm, own) = if path.extension().and_then(|e| e.to_str()) == Some("spx") {
                let s = spx::open(&path)?;
                let w = s
                    .files
                    .get(spx::PLUGIN_WASM)
                    .cloned()
                    .ok_or_else(|| anyhow!("no plugin.wasm in package"))?;
                (w, Some(s.manifest))
            } else {
                (
                    std::fs::read(&path).with_context(|| path.display().to_string())?,
                    None,
                )
            };
            let m = match mpath {
                Some(p) => Some(load_manifest(&p)?.0),
                None => own,
            };
            let r = inspect::inspect(&wasm, m.as_ref(), max_bytes);
            let name = path.display().to_string();
            let diags: Vec<_> = r
                .diagnostics
                .iter()
                .cloned()
                .map(|d| d.in_file(name.clone()))
                .collect();
            match format {
                Format::Json => println!("{}", serde_json::to_string_pretty(&r)?),
                _ => {
                    if format == Format::Text {
                        println!("{}  {} bytes, component: {}", r.sha256, r.size, r.component);
                        for i in &r.imports {
                            println!("import {i}");
                        }
                        for e in &r.exports {
                            println!("export {e}");
                        }
                    }
                    emit(&diags, format);
                }
            }
            Ok(i32::from(diag::has_errors(&diags)))
        }
        Cmd::Pack {
            dir,
            out,
            wasm,
            client_dist,
        } => {
            let (m, bytes) = spx::pack(&dir, &spx::PackOptions { wasm, client_dist })?;
            std::fs::write(&out, &bytes).with_context(|| out.display().to_string())?;
            let canonical = spx::file_name(&m.id, &m.version);
            println!(
                "{}  {}  ({} {}, {} bytes)",
                spx::sha256_hex(&bytes),
                out.display(),
                m.id,
                m.version,
                bytes.len()
            );
            if file_name(&out) != canonical {
                eprintln!("note: the marketplace names this package {canonical}");
            }
            Ok(0)
        }
        Cmd::Keygen { out, force } => {
            let mut keyp = out.as_os_str().to_owned();
            keyp.push(".key");
            let mut pubp = out.as_os_str().to_owned();
            pubp.push(".pub");
            let (keyp, pubp) = (PathBuf::from(keyp), PathBuf::from(pubp));
            if !force {
                ensure!(
                    !keyp.exists() && !pubp.exists(),
                    "{} or {} exists (use --force)",
                    keyp.display(),
                    pubp.display()
                );
            }
            let sk = SecretKey::generate()?;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut f = opts
                .open(&keyp)
                .with_context(|| keyp.display().to_string())?;
            f.write_all(sk.to_minisign()?.as_bytes())?;
            std::fs::write(&pubp, sk.public().to_minisign())?;
            println!(
                "secret key: {} (keep it offline or in a protected secret store)",
                keyp.display()
            );
            println!("public key: {}", pubp.display());
            println!("key id: {}", sign::key_id_hex(&sk.key_id));
            println!("minisign -P {}", sk.public().to_base64());
            Ok(0)
        }
        Cmd::Sign { file, key, out } => {
            let sk = load_secret(&key)?;
            let p = sign_file(&file, &sk, out.as_deref())?;
            println!("{}", p.display());
            Ok(0)
        }
        Cmd::Verify {
            file,
            pubkey,
            sig,
            json,
        } => {
            let pk = load_public(&pubkey)?;
            let r = verify_file(&file, &pk, sig.as_deref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!("OK {} sha256:{} key:{}", r.file, r.sha256, r.key_id);
                if let (Some(id), Some(v)) = (&r.id, &r.version) {
                    println!("   package {id} {v}");
                }
                println!("   trusted comment: {}", r.trusted_comment);
                for w in &r.warnings {
                    eprintln!("warning: {w}");
                }
            }
            Ok(0)
        }
        Cmd::DiffPerms {
            old,
            new,
            format,
            out,
        } => {
            let old_m = if old == "none" {
                None
            } else {
                Some(load_manifest(Path::new(&old))?.0)
            };
            let (new_m, _) = load_manifest(&new)?;
            let d = diff::diff(old_m.as_ref(), &new_m);
            let text = match format {
                DiffFormat::Text => d.render_text(),
                DiffFormat::Markdown => d.render_markdown(),
                DiffFormat::Json => index::to_json(&d),
            };
            match out {
                Some(p) => std::fs::write(&p, text)?,
                None => print!("{text}"),
            }
            Ok(d.exit_code())
        }
        Cmd::Index(IndexCmd::Build {
            dir,
            base_url,
            attestation_url,
            entries,
            previous,
            previous_sig,
            pubkey,
            published_at,
            generated_at,
            out,
        }) => {
            let previous = match previous {
                Some(p) => {
                    let pk = load_public(pubkey.as_deref().unwrap())?;
                    verify_file(&p, &pk, previous_sig.as_deref())
                        .context("verifying the previous index")?;
                    let idx: index::Index =
                        serde_json::from_str(&read_text(&p)?).context("previous index")?;
                    Some(idx)
                }
                None => None,
            };
            let now = index::now_rfc3339();
            let opts = index::BuildOptions {
                base_url,
                attestation_url,
                entries_dir: entries,
                previous,
                published_at: published_at.unwrap_or_else(|| now.clone()),
                generated_at: generated_at.unwrap_or(now),
            };
            let pkgs = index::spx_files(&dir)?;
            let idx = index::build(&pkgs, &opts)?;
            std::fs::write(&out, index::to_json(&idx))?;
            println!(
                "{} ({} entries, {} new packages)",
                out.display(),
                idx.plugins.len(),
                pkgs.len()
            );
            Ok(0)
        }
        Cmd::Index(IndexCmd::Sign { files, key }) => {
            ensure!(!files.is_empty(), "no files to sign");
            let sk = load_secret(&key)?;
            for f in files {
                // Refuse to sign something that is not what it claims to be.
                let text = read_text(&f)?;
                match file_name(&f).as_str() {
                    "revoked.json" => {
                        index::Revoked::parse(&text)?;
                    }
                    _ => {
                        let idx: index::Index = serde_json::from_str(&text)
                            .with_context(|| format!("{} is not an index", f.display()))?;
                        ensure!(
                            idx.schema == index::INDEX_SCHEMA,
                            "unsupported index schema"
                        );
                    }
                }
                println!("{}", sign_file(&f, &sk, None)?.display());
            }
            Ok(0)
        }
        Cmd::Revoke(RevokeCmd::Add {
            file,
            id,
            versions,
            sha256,
            reason,
            at,
        }) => {
            let mut r = if file.exists() {
                index::Revoked::parse(&read_text(&file)?)?
            } else {
                index::Revoked::default()
            };
            r.add(index::Revocation {
                id,
                versions: if versions.is_empty() {
                    vec!["*".into()]
                } else {
                    versions
                },
                sha256,
                reason,
                revoked_at: at.unwrap_or_else(index::now_rfc3339),
            })?;
            std::fs::write(&file, index::to_json(&r))?;
            println!(
                "{} ({} revocations); sign it with `sp-plugin index sign`",
                file.display(),
                r.revoked.len()
            );
            Ok(0)
        }
        Cmd::Revoke(RevokeCmd::Check { file, spx: p }) => {
            let r = index::Revoked::parse(&read_text(&file)?)?;
            let s = spx::open(&p)?;
            match r.find(&s.manifest.id, &s.manifest.version, &s.sha256) {
                Some(x) => {
                    println!(
                        "REVOKED {} {}: {} ({})",
                        s.manifest.id, s.manifest.version, x.reason, x.revoked_at
                    );
                    Ok(4)
                }
                None => {
                    println!("not revoked: {} {}", s.manifest.id, s.manifest.version);
                    Ok(0)
                }
            }
        }
        Cmd::Entry(EntryCmd::Lint {
            entries,
            manifest: mpath,
            plugins_dir,
            official,
            format,
        }) => {
            ensure!(!entries.is_empty(), "no entry files given");
            ensure!(
                mpath.is_none() || entries.len() == 1,
                "--manifest checks exactly one entry"
            );
            let profile = Profile { official };
            let mut all = Vec::new();
            for e in &entries {
                let name = file_name(e);
                let (parsed, mut d) = entry::lint(&name, &read_text(e)?, profile);
                let id = name.trim_end_matches(".toml").to_string();
                if let (Some(en), Some(mp)) = (&parsed, &mpath) {
                    let (m, text) = load_manifest(mp)?;
                    d.extend(entry::check_against_manifest(&id, en, &m));
                    d.extend(
                        m.validate(&text, profile)
                            .into_iter()
                            .filter(|x| x.is_error()),
                    );
                }
                if let Some(dir) = &plugins_dir {
                    let mut ids = vec![id.clone()];
                    for f in std::fs::read_dir(dir)? {
                        let n = file_name(&f?.path());
                        if let Some(other) = n.strip_suffix(".toml") {
                            if other != id {
                                ids.push(other.to_string());
                            }
                        }
                    }
                    for (a, b) in entry::prefix_collisions(ids.iter().map(String::as_str)) {
                        if a == id || b == id {
                            d.push(diag::Diagnostic::error(
                                "entry/prefix-collision",
                                format!(
                                    "`{a}` and `{b}` own the same table prefix {}",
                                    manifest::table_prefix(&a)
                                ),
                            ));
                        }
                    }
                }
                all.extend(d.into_iter().map(|x| x.in_file(format!("plugins/{name}"))));
            }
            emit(&all, format);
            Ok(i32::from(diag::has_errors(&all)))
        }
        Cmd::Fetch { repo, commit, dest } => {
            builder::checkout(&repo, &commit, &dest)?;
            println!("{commit} {}", dest.display());
            Ok(0)
        }
        Cmd::Entry(EntryCmd::Get { entry: path, field }) => {
            let name = file_name(&path);
            let (e, d) = entry::lint(&name, &read_text(&path)?, Profile::default());
            if diag::has_errors(&d) {
                emit(&d, Format::Text);
                return Ok(1);
            }
            let e = e.expect("valid entry");
            let v = match field.as_str() {
                "repo" => e.repo,
                "commit" => e.commit,
                "version" => e.version,
                "category" => e.category,
                "id" => name.trim_end_matches(".toml").to_string(),
                other => bail!("unknown field `{other}`"),
            };
            println!("{v}");
            Ok(0)
        }
        Cmd::Revoke(RevokeCmd::Init { file, at }) => {
            ensure!(!file.exists(), "{} exists", file.display());
            let r = index::Revoked {
                updated_at: at.unwrap_or_else(index::now_rfc3339),
                ..Default::default()
            };
            index::check_rfc3339(&r.updated_at)?;
            std::fs::write(&file, index::to_json(&r))?;
            println!("{}", file.display());
            Ok(0)
        }
        Cmd::Reproduce {
            repo,
            commit,
            spx: expected,
            work,
            wasm_tools,
            jobs,
        } => {
            let tmp;
            let work = match work {
                Some(w) => w,
                None => {
                    tmp = tempfile::tempdir()?;
                    tmp.path().to_path_buf()
                }
            };
            let r = builder::reproduce(
                &repo,
                &commit,
                &expected,
                &work,
                &builder::BuildOptions {
                    wasm_tools,
                    jobs,
                    ..Default::default()
                },
            )?;
            println!("expected {}", r.expected_sha256);
            println!("rebuilt  {}  {}", r.actual_sha256, r.rebuilt.display());
            if r.matches {
                println!("reproducible: identical bytes");
                Ok(0)
            } else {
                println!("NOT reproducible; differing entries:");
                for e in &r.differing_entries {
                    println!("  {e}");
                }
                Ok(2)
            }
        }
        Cmd::Test {
            spx: p,
            suite,
            inputs,
            config,
            json,
            allow_missing_harness,
        } => {
            let s = spx::open(&p)?;
            harness::run(
                &s,
                suite,
                allow_missing_harness,
                &harness::Options {
                    inputs,
                    config,
                    json,
                },
            )
        }
    }
}
