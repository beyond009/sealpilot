//! `index.json` (the marketplace listing) and `revoked.json` (the revocation
//! list). Both are published on GitHub Pages next to a detached minisign
//! signature (`index.json.minisig`, `revoked.json.minisig`) made with the
//! marketplace key.

use crate::diag::has_errors;
use crate::entry::{self, Entry};
use crate::manifest::{I18n, Profile, Risk};
use crate::spx::{self, Spx};
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const INDEX_SCHEMA: u32 = 1;
pub const REVOKED_SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Index {
    pub schema: u32,
    pub generated_at: String,
    pub plugins: Vec<IndexEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionSummary {
    pub permission: String,
    pub risk: Risk,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexEntry {
    pub id: String,
    pub name: I18n,
    pub description: I18n,
    pub version: String,
    pub api: String,
    pub kind: String,
    pub category: Option<String>,
    pub license: Option<String>,
    pub repository: Option<String>,
    /// Source commit the package was rebuilt from.
    pub commit: Option<String>,
    pub file: String,
    pub url: String,
    pub signature_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation_url: Option<String>,
    pub sha256: String,
    pub size: u64,
    pub permissions: Vec<PermissionSummary>,
    /// Highest permission risk.
    pub risk: Risk,
    pub published_at: String,
}

#[derive(Debug, Clone, Default)]
pub struct BuildOptions {
    /// URL of each package. Either a prefix (`<base>/<file>` is appended) or a
    /// template with `{id}`, `{version}`, `{file}`, `{tag}` (`<id>-v<version>`),
    /// `{sha256}`.
    pub base_url: String,
    /// Same placeholders; for the build-provenance attestation.
    pub attestation_url: Option<String>,
    /// Marketplace `plugins/` directory. When set, every package needs an entry
    /// (commit and category come from it) and previous index entries without an
    /// entry file are dropped (delisted).
    pub entries_dir: Option<PathBuf>,
    /// The index currently published; its entries are kept.
    pub previous: Option<Index>,
    /// RFC 3339 UTC time for new entries.
    pub published_at: String,
    pub generated_at: String,
}

pub fn now_rfc3339() -> String {
    // SOURCE_DATE_EPOCH keeps CI output reproducible when set.
    let t = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
        .unwrap_or_else(chrono::Utc::now);
    t.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn check_rfc3339(s: &str) -> Result<()> {
    chrono::DateTime::parse_from_rfc3339(s)
        .map_err(|e| anyhow!("`{s}` is not an RFC 3339 time: {e}"))?;
    Ok(())
}

pub fn tag_name(id: &str, version: &str) -> String {
    format!("{id}-v{version}")
}

fn expand(template: &str, id: &str, version: &str, file: &str, sha256: &str) -> String {
    if template.contains('{') {
        template
            .replace("{id}", id)
            .replace("{version}", version)
            .replace("{file}", file)
            .replace("{tag}", &tag_name(id, version))
            .replace("{sha256}", sha256)
    } else {
        format!("{}/{}", template.trim_end_matches('/'), file)
    }
}

fn version_key(v: &str) -> semver::Version {
    semver::Version::parse(v).unwrap_or_else(|_| semver::Version::new(0, 0, 0))
}

/// List `*.spx` files in a directory (sorted).
pub fn spx_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut v = Vec::new();
    for e in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let p = e?.path();
        if p.extension().and_then(|x| x.to_str()) == Some("spx") && p.is_file() {
            v.push(p);
        }
    }
    v.sort();
    Ok(v)
}

fn load_entry(dir: &Path, id: &str) -> Result<Option<Entry>> {
    let p = dir.join(format!("{id}.toml"));
    if !p.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&p)?;
    let (e, d) = entry::lint(&format!("{id}.toml"), &text, Profile::default());
    if has_errors(&d) {
        bail!(
            "entry {}: {}",
            p.display(),
            d.iter()
                .map(|x| x.to_string())
                .collect::<Vec<_>>()
                .join("; ")
        );
    }
    Ok(e)
}

pub fn entry_for(spx: &Spx, e: Option<&Entry>, opts: &BuildOptions) -> IndexEntry {
    let m = &spx.manifest;
    let file = spx.file_name();
    let url = expand(&opts.base_url, &m.id, &m.version, &file, &spx.sha256);
    IndexEntry {
        id: m.id.clone(),
        name: m.name.clone(),
        description: m.description.clone(),
        version: m.version.clone(),
        api: m.api.clone(),
        kind: "wasm".into(),
        category: e.map(|e| e.category.clone()),
        license: m.license.clone(),
        repository: m.repository.clone(),
        commit: e.map(|e| e.commit.clone()),
        signature_url: format!("{url}.minisig"),
        attestation_url: opts
            .attestation_url
            .as_ref()
            .map(|t| expand(t, &m.id, &m.version, &file, &spx.sha256)),
        url,
        file,
        sha256: spx.sha256.clone(),
        size: spx.size,
        permissions: m
            .permissions()
            .iter()
            .map(|p| PermissionSummary {
                permission: p.to_string(),
                risk: p.risk(),
            })
            .collect(),
        risk: m.risk(),
        published_at: opts.published_at.clone(),
    }
}

/// Build the index from packages, merged with the previously published index.
pub fn build(packages: &[PathBuf], opts: &BuildOptions) -> Result<Index> {
    ensure!(
        opts.base_url.starts_with("https://"),
        "--base-url must be an https URL"
    );
    check_rfc3339(&opts.published_at)?;
    check_rfc3339(&opts.generated_at)?;

    // (id, version) -> entry
    let mut out: BTreeMap<(String, String), IndexEntry> = BTreeMap::new();
    if let Some(prev) = &opts.previous {
        ensure!(
            prev.schema == INDEX_SCHEMA,
            "previous index has schema {}",
            prev.schema
        );
        for e in &prev.plugins {
            if let Some(dir) = &opts.entries_dir {
                if !dir.join(format!("{}.toml", e.id)).is_file() {
                    continue; // delisted
                }
            }
            out.insert((e.id.clone(), e.version.clone()), e.clone());
        }
    }

    for path in packages {
        let spx = spx::open(path)?;
        let m = &spx.manifest;
        let diags = m.validate(&spx.manifest_text, Profile::default());
        if has_errors(&diags) {
            bail!(
                "{}: manifest does not pass marketplace lint:\n  {}",
                path.display(),
                diags
                    .iter()
                    .filter(|d| d.is_error())
                    .map(|d| d.to_string())
                    .collect::<Vec<_>>()
                    .join("\n  ")
            );
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        ensure!(
            name == spx.file_name(),
            "{}: package must be named {}",
            path.display(),
            spx.file_name()
        );
        let e = match &opts.entries_dir {
            Some(dir) => {
                let e = load_entry(dir, &m.id)?.ok_or_else(|| {
                    anyhow!(
                        "{}: no marketplace entry plugins/{}.toml",
                        path.display(),
                        m.id
                    )
                })?;
                let d = entry::check_against_manifest(&m.id, &e, m);
                ensure!(
                    !has_errors(&d),
                    "{}: {}",
                    path.display(),
                    d.iter()
                        .map(|x| x.to_string())
                        .collect::<Vec<_>>()
                        .join("; ")
                );
                Some(e)
            }
            None => None,
        };
        let new = entry_for(&spx, e.as_ref(), opts);
        let key = (m.id.clone(), m.version.clone());
        match out.get(&key) {
            Some(old) if old.sha256 != new.sha256 => bail!(
                "{} {} is already listed with a different sha256; versions are immutable, bump the version",
                m.id,
                m.version
            ),
            Some(_) => {} // already listed: keep the original published_at
            None => {
                out.insert(key, new);
            }
        }
    }

    let ids: Vec<&str> = {
        let mut v: Vec<&str> = out.keys().map(|(id, _)| id.as_str()).collect();
        v.dedup();
        v
    };
    let collisions = entry::prefix_collisions(ids);
    ensure!(
        collisions.is_empty(),
        "table prefix collision between ids: {collisions:?}"
    );

    let mut plugins: Vec<IndexEntry> = out.into_values().collect();
    plugins.sort_by(|a, b| {
        a.id.cmp(&b.id)
            .then(version_key(&b.version).cmp(&version_key(&a.version)))
    });
    Ok(Index {
        schema: INDEX_SCHEMA,
        generated_at: opts.generated_at.clone(),
        plugins,
    })
}

pub fn to_json<T: Serialize>(v: &T) -> String {
    let mut s = serde_json::to_string_pretty(v).expect("serialise");
    s.push('\n');
    s
}

// ---------------------------------------------------------------------------
// revoked.json
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revoked {
    pub schema: u32,
    pub updated_at: String,
    pub revoked: Vec<Revocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revocation {
    pub id: String,
    /// Exact versions, or `["*"]` for every version.
    pub versions: Vec<String>,
    /// Optional package hashes, for revoking one specific build.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sha256: Vec<String>,
    pub reason: String,
    pub revoked_at: String,
}

impl Default for Revoked {
    fn default() -> Self {
        Self {
            schema: REVOKED_SCHEMA,
            updated_at: "1970-01-01T00:00:00Z".into(),
            revoked: Vec::new(),
        }
    }
}

impl Revoked {
    pub fn parse(text: &str) -> Result<Self> {
        let r: Revoked = serde_json::from_str(text).context("revoked.json")?;
        ensure!(
            r.schema == REVOKED_SCHEMA,
            "revoked.json schema {} is not supported",
            r.schema
        );
        Ok(r)
    }

    /// Add a revocation. Revocations are never removed by this tool: lifting
    /// one is a deliberate manual edit, reviewed like any other change.
    pub fn add(&mut self, r: Revocation) -> Result<()> {
        let diags = crate::manifest::check_id(&r.id, Profile { official: true });
        ensure!(!has_errors(&diags), "invalid id `{}`", r.id);
        ensure!(!r.versions.is_empty(), "at least one version (or `*`)");
        for v in &r.versions {
            ensure!(
                v == "*" || semver::Version::parse(v).is_ok(),
                "version `{v}` is neither semver nor `*`"
            );
        }
        for h in &r.sha256 {
            ensure!(
                h.len() == 64
                    && h.bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                "sha256 `{h}` is not 64 lower-case hex digits"
            );
        }
        ensure!(!r.reason.trim().is_empty(), "a reason is required");
        ensure!(
            !r.reason.contains(['\n', '\r']),
            "the reason must be one line"
        );
        check_rfc3339(&r.revoked_at)?;
        self.updated_at = r.revoked_at.clone();
        self.revoked.push(r);
        self.revoked
            .sort_by(|a, b| a.id.cmp(&b.id).then(a.revoked_at.cmp(&b.revoked_at)));
        Ok(())
    }

    /// The revocation matching a package, if any.
    pub fn find(&self, id: &str, version: &str, sha256: &str) -> Option<&Revocation> {
        self.revoked.iter().find(|r| {
            r.id == id
                && (r.versions.iter().any(|v| v == "*" || v == version))
                && (r.sha256.is_empty() || r.sha256.iter().any(|h| h == sha256))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates() {
        assert_eq!(
            expand(
                "https://x/releases/download/{tag}/{file}",
                "a.b",
                "1.0.0",
                "a.b-1.0.0.spx",
                "00"
            ),
            "https://x/releases/download/a.b-v1.0.0/a.b-1.0.0.spx"
        );
        assert_eq!(
            expand("https://x/dl/", "a.b", "1.0.0", "f.spx", "00"),
            "https://x/dl/f.spx"
        );
    }

    #[test]
    fn revocations() {
        let mut r = Revoked::default();
        r.add(Revocation {
            id: "acme.x".into(),
            versions: vec!["*".into()],
            sha256: vec![],
            reason: "exfiltrates notes".into(),
            revoked_at: "2026-12-19T00:00:00Z".into(),
        })
        .unwrap();
        assert!(r.find("acme.x", "9.9.9", "ab").is_some());
        assert!(r.find("acme.y", "1.0.0", "ab").is_none());
        let back = Revoked::parse(&to_json(&r)).unwrap();
        assert_eq!(back, r);
        assert!(r
            .add(Revocation {
                id: "acme.x".into(),
                versions: vec!["latest".into()],
                sha256: vec![],
                reason: "x".into(),
                revoked_at: "2026-12-19T00:00:00Z".into(),
            })
            .is_err());
    }
}
