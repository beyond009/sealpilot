//! `sp-plugin lint`: every static check on a plugin source tree or a packed
//! `.spx`.

use crate::bundle;
use crate::diag::Diagnostic;
use crate::manifest::{self, Kind, Manifest, Profile};
use crate::spx::{self, Files};
use crate::sql;
use anyhow::{Context, Result};
use regex::Regex;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

/// Where the files came from: a source checkout or a packed `.spx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Source,
    Package,
}

/// Directories never read from a source tree.
const SKIP_DIRS: &[&str] = &["target", "node_modules", ".git"];
/// Larger source files are not loaded (bundles and wasm are capped elsewhere).
const MAX_SOURCE_FILE: u64 = 16 * 1024 * 1024;

static TOOLCHAIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^1\.[0-9]+\.[0-9]+$").unwrap());
static I18N_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^i18n/[a-z]{2}(-[A-Z][A-Za-z]{1,3})?\.json$").unwrap());

/// Load the files of a plugin source tree that lint looks at.
pub fn load_source(dir: &Path) -> Result<Files> {
    let mut files = Files::new();
    let walker = walkdir::WalkDir::new(dir)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0 || {
                let n = e.file_name().to_string_lossy();
                !(e.file_type().is_dir() && (SKIP_DIRS.contains(&n.as_ref()) || n.starts_with('.')))
            }
        });
    for e in walker {
        let e = e?;
        if !e.file_type().is_file() {
            continue;
        }
        if e.metadata()?.len() > MAX_SOURCE_FILE {
            continue;
        }
        let rel = e
            .path()
            .strip_prefix(dir)?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        files.insert(
            rel,
            std::fs::read(e.path()).with_context(|| e.path().display().to_string())?,
        );
    }
    Ok(files)
}

/// Lint a directory, a `plugin.toml` path, or an `.spx`.
pub fn lint_path(path: &Path, profile: Profile) -> Result<Vec<Diagnostic>> {
    if path.extension().and_then(|e| e.to_str()) == Some("spx") {
        let bytes = std::fs::read(path).with_context(|| path.display().to_string())?;
        let files =
            match spx::read_zip(&bytes).and_then(|f| spx::check_manifest_sha256(&f).map(|_| f)) {
                Ok(f) => f,
                Err(e) => return Ok(vec![Diagnostic::error("spx/format", format!("{e:#}"))]),
            };
        return Ok(lint_files(&files, Origin::Package, profile));
    }
    let dir = if path.is_file() {
        path.parent().unwrap_or(Path::new(".")).to_path_buf()
    } else {
        path.to_path_buf()
    };
    let files = load_source(&dir)?;
    Ok(lint_files(&files, Origin::Source, profile))
}

pub fn lint_files(files: &Files, origin: Origin, profile: Profile) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    let Some(raw) = files.get(spx::PLUGIN_TOML) else {
        return vec![Diagnostic::error(
            "manifest/missing",
            "plugin.toml not found",
        )];
    };
    let Ok(text) = std::str::from_utf8(raw) else {
        return vec![
            Diagnostic::error("manifest/encoding", "plugin.toml is not UTF-8")
                .in_file("plugin.toml"),
        ];
    };
    let m = match manifest::parse(text) {
        Ok(m) => m,
        Err(e) => {
            return vec![Diagnostic::error("manifest/schema", e.message).at("plugin.toml", e.line)];
        }
    };
    d.extend(m.validate(text, profile));

    if origin == Origin::Source && m.kind == Kind::Wasm {
        d.extend(check_toolchain(files, profile));
        if !files.contains_key("Cargo.lock") {
            d.push(
                Diagnostic::error(
                    "build/lockfile",
                    "Cargo.lock must be committed; CI builds with --locked",
                )
                .in_file("Cargo.lock"),
            );
        }
        match files.get("Cargo.toml") {
            None => d.push(
                Diagnostic::error("build/cargo", "Cargo.toml not found").in_file("Cargo.toml"),
            ),
            Some(raw) => d.extend(check_path_dependencies(&String::from_utf8_lossy(raw))),
        }
        if files.contains_key("client/package.json")
            && !files.contains_key("client/package-lock.json")
        {
            d.push(
                Diagnostic::error(
                    "client/lockfile",
                    "client/package-lock.json is missing; `sp-plugin build` creates it with npm install. \
                     Commit it: the marketplace builds the bundle with `npm ci`",
                )
                .in_file("client/package-lock.json"),
            );
        }
    }
    if origin == Origin::Package && m.kind == Kind::Wasm {
        match files.get(spx::PLUGIN_WASM) {
            None => d.push(Diagnostic::error("spx/wasm", "plugin.wasm is missing")),
            Some(w) if w.len() > spx::MAX_WASM_BYTES => d.push(Diagnostic::error(
                "size/wasm",
                format!(
                    "plugin.wasm is {} bytes; the cap is {}",
                    w.len(),
                    spx::MAX_WASM_BYTES
                ),
            )),
            Some(_) => {}
        }
    }

    d.extend(check_migrations(files, &m));
    d.extend(check_i18n(files));
    d.extend(check_client(files, &m, origin));
    d
}

/// Dependencies on a local path (`sp-plugin new --sdk-path`, or a hand edit) build here but not in the
/// marketplace, which rebuilds from the plugin's repository alone. Paths inside the project are fine.
fn check_path_dependencies(cargo_toml: &str) -> Vec<Diagnostic> {
    let Ok(v) = cargo_toml.parse::<toml::Table>() else {
        return Vec::new();
    };
    let mut tables: Vec<&toml::Table> = Vec::new();
    let kinds = ["dependencies", "build-dependencies", "dev-dependencies"];
    for k in kinds {
        if let Some(t) = v.get(k).and_then(|t| t.as_table()) {
            tables.push(t);
        }
    }
    for t in v
        .get("target")
        .and_then(|t| t.as_table())
        .into_iter()
        .flat_map(|t| t.values())
    {
        for k in kinds {
            if let Some(t) = t.get(k).and_then(|t| t.as_table()) {
                tables.push(t);
            }
        }
    }
    let mut d = Vec::new();
    for t in tables {
        for (name, dep) in t {
            let Some(path) = dep.get("path").and_then(|p| p.as_str()) else {
                continue;
            };
            let p = Path::new(path);
            let outside = p.is_absolute()
                || p.components()
                    .any(|c| matches!(c, std::path::Component::ParentDir));
            if outside {
                d.push(
                    Diagnostic::warning(
                        "build/path-dependency",
                        format!(
                            "dependency `{name}` is a local path ({path}); the marketplace rebuilds from your \
                             repository alone, so use a git or crates.io source before publishing"
                        ),
                    )
                    .in_file("Cargo.toml"),
                );
            }
        }
    }
    d
}

fn check_toolchain(files: &Files, profile: Profile) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    let sev = |code, msg: String| {
        if profile.official {
            Diagnostic::warning(code, msg)
        } else {
            Diagnostic::error(code, msg)
        }
    };
    let (file, channel, targets) = if let Some(raw) = files.get("rust-toolchain.toml") {
        let text = String::from_utf8_lossy(raw);
        let v: toml::Value = match toml::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                return vec![Diagnostic::error(
                    "build/toolchain",
                    format!("rust-toolchain.toml: {}", e.message()),
                )
                .in_file("rust-toolchain.toml")]
            }
        };
        let tc = v.get("toolchain");
        // `path` makes rustup run a toolchain from the repository itself: code
        // execution on whatever machine runs `cargo` in the checkout.
        const KEYS: &[&str] = &["channel", "targets", "components", "profile"];
        let extra: Vec<String> = tc
            .and_then(|t| t.as_table())
            .map(|t| {
                t.keys()
                    .filter(|k| !KEYS.contains(&k.as_str()))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let top_extra = v
            .as_table()
            .map(|t| t.keys().any(|k| k != "toolchain"))
            .unwrap_or(false);
        if !extra.is_empty() || top_extra {
            d.push(
                Diagnostic::error(
                    "build/toolchain",
                    format!(
                        "rust-toolchain.toml may only set toolchain.{{{}}}; found {}",
                        KEYS.join(","),
                        if extra.is_empty() {
                            "other tables".to_string()
                        } else {
                            extra.join(", ")
                        }
                    ),
                )
                .in_file("rust-toolchain.toml"),
            );
        }
        let channel = tc
            .and_then(|t| t.get("channel"))
            .and_then(|c| c.as_str())
            .map(str::to_string);
        let targets: Vec<String> = tc
            .and_then(|t| t.get("targets"))
            .and_then(|t| t.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        ("rust-toolchain.toml", channel, Some(targets))
    } else if let Some(raw) = files.get("rust-toolchain") {
        let text = String::from_utf8_lossy(raw).trim().to_string();
        ("rust-toolchain", Some(text), None)
    } else {
        return vec![sev(
            "build/toolchain",
            "rust-toolchain.toml is required: pin an exact toolchain (channel = \"1.x.y\") for reproducible builds".into(),
        )
        .in_file("rust-toolchain.toml")];
    };
    match channel {
        Some(c) if TOOLCHAIN_RE.is_match(&c) => {}
        Some(c) => d.push(
            sev(
                "build/toolchain",
                format!("toolchain channel `{c}` is not pinned; use an exact stable version like \"1.100.1\""),
            )
            .in_file(file),
        ),
        None => d.push(sev("build/toolchain", "toolchain.channel is missing".into()).in_file(file)),
    }
    if let Some(t) = targets {
        if !t.iter().any(|x| x == "wasm32-unknown-unknown") {
            d.push(
                Diagnostic::warning(
                    "build/toolchain",
                    "toolchain.targets should include \"wasm32-unknown-unknown\"",
                )
                .in_file(file),
            );
        }
    }
    d
}

fn check_migrations(files: &Files, m: &Manifest) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    let Some(storage) = &m.storage else {
        if files
            .keys()
            .any(|k| k.starts_with("migrations/") && k.ends_with(".sql"))
        {
            d.push(Diagnostic::warning(
                "migrations/undeclared",
                "migrations/ has SQL files but plugin.toml has no [storage]; they are not packed",
            ));
        }
        return d;
    };
    let prefix = format!("{}/", storage.migrations);
    let mut sqls = Vec::new();
    for (k, v) in files.range(prefix.clone()..) {
        let Some(name) = k.strip_prefix(&prefix) else {
            break;
        };
        if name.contains('/') {
            d.push(
                Diagnostic::error(
                    "migrations/layout",
                    "migrations must be files directly in the directory",
                )
                .in_file(k),
            );
            continue;
        }
        match String::from_utf8(v.clone()) {
            Ok(s) => sqls.push((name.to_string(), s)),
            Err(_) => d.push(Diagnostic::error("migrations/encoding", "not UTF-8").in_file(k)),
        }
    }
    if sqls.is_empty() {
        d.push(Diagnostic::warning(
            "migrations/empty",
            format!(
                "[storage] is declared but {} has no migrations",
                storage.migrations
            ),
        ));
    }
    d.extend(sql::check_migrations(
        &storage.migrations,
        &sqls,
        &m.table_prefix(),
    ));
    d
}

fn json_keys(v: &serde_json::Value, prefix: &str, out: &mut BTreeSet<String>, bad: &mut bool) {
    match v {
        serde_json::Value::Object(map) => {
            for (k, x) in map {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                json_keys(x, &key, out, bad);
            }
        }
        serde_json::Value::String(_) => {
            out.insert(prefix.to_string());
        }
        _ => *bad = true,
    }
}

fn check_i18n(files: &Files) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    let mut keys: Vec<(String, BTreeSet<String>)> = Vec::new();
    for (k, v) in files.range("i18n/".to_string()..) {
        if !k.starts_with("i18n/") {
            break;
        }
        if !I18N_RE.is_match(k) {
            d.push(
                Diagnostic::error(
                    "i18n/file-name",
                    "i18n files are i18n/<lang>.json (e.g. zh.json, en.json)",
                )
                .in_file(k),
            );
            continue;
        }
        match serde_json::from_slice::<serde_json::Value>(v) {
            Ok(j @ serde_json::Value::Object(_)) => {
                let mut set = BTreeSet::new();
                let mut bad = false;
                json_keys(&j, "", &mut set, &mut bad);
                if bad {
                    d.push(
                        Diagnostic::error(
                            "i18n/shape",
                            "values must be strings (nested objects allowed)",
                        )
                        .in_file(k),
                    );
                }
                keys.push((k.clone(), set));
            }
            Ok(_) => d.push(Diagnostic::error("i18n/shape", "must be a JSON object").in_file(k)),
            Err(e) => {
                d.push(Diagnostic::error("i18n/json", format!("invalid JSON: {e}")).in_file(k))
            }
        }
    }
    let langs: BTreeSet<&str> = keys.iter().map(|(k, _)| k.as_str()).collect();
    if !keys.is_empty() && !(langs.contains("i18n/zh.json") && langs.contains("i18n/en.json")) {
        d.push(Diagnostic::warning(
            "i18n/languages",
            "provide both i18n/zh.json and i18n/en.json",
        ));
    }
    if let (Some((_, zh)), Some((_, en))) = (
        keys.iter().find(|(k, _)| k == "i18n/zh.json"),
        keys.iter().find(|(k, _)| k == "i18n/en.json"),
    ) {
        let missing_zh: Vec<_> = en.difference(zh).cloned().collect();
        let missing_en: Vec<_> = zh.difference(en).cloned().collect();
        if !missing_zh.is_empty() {
            d.push(
                Diagnostic::warning(
                    "i18n/keys",
                    format!("missing in zh.json: {}", missing_zh.join(", ")),
                )
                .in_file("i18n/zh.json"),
            );
        }
        if !missing_en.is_empty() {
            d.push(
                Diagnostic::warning(
                    "i18n/keys",
                    format!("missing in en.json: {}", missing_en.join(", ")),
                )
                .in_file("i18n/en.json"),
            );
        }
    }
    d
}

fn check_client(files: &Files, m: &Manifest, origin: Origin) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    let client_files: Vec<(&String, &Vec<u8>)> = files
        .range("client/".to_string()..)
        .take_while(|(k, _)| k.starts_with("client/"))
        .collect();
    match (&m.client, origin) {
        (Some(c), Origin::Source) => {
            if !files.contains_key(&c.entry) {
                d.push(Diagnostic::error(
                    "client/entry",
                    format!("client.entry `{}` does not exist", c.entry),
                ));
            }
        }
        (Some(_), Origin::Package) => {
            if !files.contains_key(spx::CLIENT_ENTRY) {
                d.push(Diagnostic::error(
                    "client/entry",
                    format!("{} is missing from the package", spx::CLIENT_ENTRY),
                ));
            }
        }
        (None, Origin::Package) if !client_files.is_empty() => {
            d.push(Diagnostic::error(
                "client/undeclared",
                "the package has client/ files but plugin.toml has no [client]",
            ));
        }
        _ => {}
    }
    for (k, v) in client_files {
        if bundle::is_scanned(k) {
            d.extend(bundle::scan_file(k, &String::from_utf8_lossy(v)));
        }
    }
    d
}
