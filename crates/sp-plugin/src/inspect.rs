//! `sp-plugin inspect`: the WASM import allowlist and size cap (RFC §10, §12).
//!
//! Rules:
//! - the file is a WebAssembly *component* (not a core module);
//! - every top-level import is `sealpilot:plugin/<interface>[@0.1.x]`; nothing
//!   from `wasi:` or anywhere else;
//! - it validates with threads, shared-everything threads, multi-memory and
//!   memory64 disabled (the host disables them too);
//! - it is at most [`crate::spx::MAX_WASM_BYTES`] by default.
//!
//! Two back ends:
//! - with the cargo feature `inspect` (part of `wasm`, what CI uses; the app's installer): `sealpilot_wasm_host::inspect`,
//!   the exact check the host runs before compiling a plugin. It also finds the
//!   world from the exports, and only the world's imports are accepted;
//! - without it, a fallback that shells out to `wasm-tools component wit` and
//!   `wasm-tools validate` (both on `PATH`). It checks imports and proposals but
//!   cannot determine the world.
//!
//! The static privacy pre-check (URLs whose host is not in `net`) runs in both.

use crate::diag::Diagnostic;
use crate::manifest::Manifest;
use regex::bytes::Regex;
use serde::Serialize;
use std::collections::BTreeSet;
use std::sync::LazyLock;

pub const IMPORT_PACKAGE: &str = "sealpilot:plugin";
/// The WIT package version the host implements (`sealpilot_wasm_host::inspect::PACKAGE_VERSION`).
pub const SUPPORTED_WIT_VERSION: &str = "0.1.0";

/// Host interfaces (RFC §10) and the manifest grant each one needs. A call
/// without the grant is refused by the host; lint warns early.
pub const INTERFACES: &[(&str, Option<&str>)] = &[
    ("log", None),
    ("types", None),
    ("clock", None),
    ("trades", Some("read:trades")),
    ("kv", None),
    ("http", Some("net:*")),
    ("vault", Some("secrets:*")),
    ("llm", Some("llm:use")),
    ("notify", Some("notify:send")),
    ("events", None),
];

#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub component: bool,
    /// The world the exports match (only known with the `wasm` feature).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub world: Option<String>,
    pub size: usize,
    pub imports: Vec<String>,
    pub exports: Vec<String>,
    pub sha256: String,
    pub diagnostics: Vec<Diagnostic>,
}

/// Parse `sealpilot:plugin/trades@0.1.0` into (interface, version).
fn split_import(name: &str) -> Option<(&str, Option<&str>)> {
    let rest = name.strip_prefix(IMPORT_PACKAGE)?.strip_prefix('/')?;
    Some(match rest.split_once('@') {
        Some((i, v)) => (i, Some(v)),
        None => (rest, None),
    })
}

/// Check the import names, plus the manifest cross-checks.
pub fn check_imports(imports: &[String], manifest: Option<&Manifest>) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    let perms: BTreeSet<String> = manifest
        .map(|m| m.permissions().iter().map(|p| p.key()).collect())
        .unwrap_or_default();
    for name in imports {
        if name.starts_with("wasi:") {
            d.push(Diagnostic::error(
                "wasm/wasi",
                format!("imports `{name}`: WASI is not linked; plugins get host functions from sealpilot:plugin only"),
            ));
            continue;
        }
        let Some((iface, version)) = split_import(name) else {
            d.push(Diagnostic::error(
                "wasm/import",
                format!("imports `{name}`: only `{IMPORT_PACKAGE}/*` imports are allowed"),
            ));
            continue;
        };
        let Some((_, need)) = INTERFACES.iter().find(|(i, _)| *i == iface) else {
            d.push(Diagnostic::error(
                "wasm/import",
                format!("imports unknown interface `{iface}` from {IMPORT_PACKAGE}"),
            ));
            continue;
        };
        if let Some(v) = version {
            if v != SUPPORTED_WIT_VERSION {
                d.push(Diagnostic::error(
                    "wasm/wit-version",
                    format!("imports `{name}`: WIT {v} is not supported (expected {SUPPORTED_WIT_VERSION})"),
                ));
            }
        }
        if let (Some(need), Some(_)) = (need, manifest) {
            let granted = match need.strip_suffix(":*") {
                Some(kind) => perms.iter().any(|p| p.starts_with(&format!("{kind}:"))),
                None => perms.contains(*need),
            };
            if !granted {
                d.push(Diagnostic::warning(
                    "wasm/ungranted",
                    format!("imports `{iface}` but the manifest does not request {need}; every call will be refused"),
                ));
            }
        }
    }
    d
}

static URL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:https?|wss?)://([a-z0-9][a-z0-9.-]{0,252})").unwrap());

/// Hosts that appear as URLs in the binary but are not granted by `net`.
/// Warning only: strings can be dead data, and the host enforces `net` anyway.
pub fn undeclared_hosts(wasm: &[u8], manifest: &Manifest) -> Vec<Diagnostic> {
    let allowed: BTreeSet<String> = manifest.permissions.net.iter().cloned().collect();
    // Rust's own panic messages and crate docs link these.
    const IGNORED: &[&str] = &["github.com", "doc.rust-lang.org", "docs.rs", "crates.io"];
    let mut seen = BTreeSet::new();
    for c in URL_RE.captures_iter(wasm) {
        let host = String::from_utf8_lossy(&c[1])
            .trim_end_matches('.')
            .to_ascii_lowercase();
        if allowed.contains(&host) || IGNORED.contains(&host.as_str()) {
            continue;
        }
        seen.insert(host);
        if seen.len() >= 50 {
            break;
        }
    }
    seen.into_iter()
        .map(|h| {
            Diagnostic::warning(
                "privacy/undeclared-host",
                format!("the binary contains a URL for `{h}`, which is not in permissions.net"),
            )
        })
        .collect()
}

/// Inspect a component. `max_bytes` is the size cap.
pub fn inspect(wasm: &[u8], manifest: Option<&Manifest>, max_bytes: usize) -> Report {
    let mut r = Report {
        size: wasm.len(),
        sha256: crate::spx::sha256_hex(wasm),
        ..Default::default()
    };
    if wasm.len() > max_bytes {
        r.diagnostics.push(Diagnostic::error(
            "size/wasm",
            format!("component is {} bytes; the cap is {max_bytes}", wasm.len()),
        ));
    }
    backend::inspect(wasm, &mut r);
    let imports = r.imports.clone();
    r.diagnostics.extend(check_imports(&imports, manifest));
    if let Some(m) = manifest {
        if let (Some(want), Some(got)) = (&m.world, &r.world) {
            if want != got {
                r.diagnostics.push(Diagnostic::error(
                    "wasm/world-mismatch",
                    format!("plugin.toml says world = \"{want}\" but the component exports the `{got}` world"),
                ));
            }
        }
        r.diagnostics.extend(undeclared_hosts(wasm, m));
    }
    r
}

#[cfg(feature = "inspect")]
mod backend {
    //! `sealpilot_wasm_host::inspect`: one definition for host and marketplace.
    use super::Report;
    use crate::diag::Diagnostic;
    use sealpilot_wasm_host::{inspect_with_limit, InspectError};

    pub fn inspect(wasm: &[u8], r: &mut Report) {
        // The size cap is applied by the caller, with its own limit.
        match inspect_with_limit(wasm, usize::MAX) {
            Ok(rep) => {
                r.component = true;
                r.world = Some(rep.world.name().to_string());
                r.imports = rep.imports;
                r.exports = rep.exports;
            }
            Err(e) => {
                r.component = !matches!(e, InspectError::NotAComponent);
                let code = match &e {
                    InspectError::TooLarge { .. } => "size/wasm",
                    InspectError::NotAComponent => "wasm/not-component",
                    InspectError::Invalid(_) => "wasm/validate",
                    InspectError::DisallowedImports(_) => "wasm/import",
                    InspectError::DisallowedExports(_) => "wasm/export",
                    InspectError::UnknownWorld(_) => "wasm/world",
                    InspectError::ImportsOutsideWorld { .. } => "wasm/world-imports",
                };
                r.diagnostics.push(Diagnostic::error(code, e.to_string()));
            }
        }
    }
}

#[cfg(not(feature = "inspect"))]
mod backend {
    //! Placeholder: shell out to `wasm-tools`.
    use super::Report;
    use crate::diag::Diagnostic;
    use std::io::Write;
    use std::process::Command;

    pub fn inspect(wasm: &[u8], r: &mut Report) {
        r.component = wasm.len() >= 8 && wasm[4..8] == [0x0d, 0x00, 0x01, 0x00];
        if !r.component {
            r.diagnostics.push(Diagnostic::error(
                "wasm/not-component",
                "this is not a component; plugins must be components (wasm-tools component new)",
            ));
            return;
        }
        let mut tmp = match tempfile::NamedTempFile::new() {
            Ok(t) => t,
            Err(e) => {
                r.diagnostics
                    .push(Diagnostic::error("wasm/tool", e.to_string()));
                return;
            }
        };
        if tmp.write_all(wasm).is_err() {
            r.diagnostics.push(Diagnostic::error(
                "wasm/tool",
                "cannot write a temporary file",
            ));
            return;
        }
        let out = Command::new("wasm-tools")
            .arg("component")
            .arg("wit")
            .arg(tmp.path())
            .output();
        let out = match out {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
            Ok(o) => {
                r.diagnostics.push(Diagnostic::error(
                    "wasm/parse",
                    format!(
                        "wasm-tools component wit failed: {}",
                        String::from_utf8_lossy(&o.stderr).trim()
                    ),
                ));
                return;
            }
            Err(e) => {
                r.diagnostics.push(Diagnostic::error(
                    "wasm/tool",
                    format!("this build has no `wasm` feature and `wasm-tools` is not runnable ({e}); install wasm-tools or rebuild with --features wasm"),
                ));
                return;
            }
        };
        // The printed root world lists `import <name>;` / `export <name>;` lines.
        // Inline `import x: interface { … }` blocks are reported by their name.
        let mut depth = 0i32;
        for line in out.lines() {
            let t = line.trim();
            if depth == 1 {
                for (kw, list) in [("import ", &mut r.imports), ("export ", &mut r.exports)] {
                    if let Some(rest) = t.strip_prefix(kw) {
                        let name = rest
                            .trim_end_matches(';')
                            .split([':', '{'])
                            .next()
                            .unwrap_or("")
                            .trim();
                        // `import sealpilot:plugin/x@0.1.0;` contains ':' in the package name.
                        let full = rest.trim_end_matches(';').trim();
                        let name = if full.contains('/') {
                            full.split_whitespace().next().unwrap_or(full)
                        } else {
                            name
                        };
                        list.push(name.to_string());
                    }
                }
            }
            depth += t.matches('{').count() as i32;
            depth -= t.matches('}').count() as i32;
        }
        let v = Command::new("wasm-tools")
            .args([
                "validate",
                "--features",
                "-threads,-shared-everything-threads,-multi-memory,-memory64",
            ])
            .arg(tmp.path())
            .output();
        match v {
            Ok(o) if o.status.success() => {}
            Ok(o) => r.diagnostics.push(Diagnostic::error(
                "wasm/validate",
                format!(
                    "does not validate with threads, multi-memory and memory64 disabled: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                ),
            )),
            Err(e) => r
                .diagnostics
                .push(Diagnostic::error("wasm/tool", e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_allowlist() {
        let d = check_imports(
            &[
                "sealpilot:plugin/log@0.1.0".into(),
                "sealpilot:plugin/trades@0.1.0".into(),
                "wasi:filesystem/types@0.2.0".into(),
                "acme:evil/x".into(),
                "sealpilot:plugin/shell@0.1.0".into(),
                "sealpilot:plugin/kv@0.2.0".into(),
            ],
            None,
        );
        let codes: Vec<_> = d.iter().map(|x| x.code).collect();
        assert_eq!(
            codes,
            [
                "wasm/wasi",
                "wasm/import",
                "wasm/import",
                "wasm/wit-version"
            ]
        );
    }
}
