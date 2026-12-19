//! Marketplace entries: `plugins/<id>.toml` in the marketplace repo (RFC §12).
//!
//! ```toml
//! repo = "https://github.com/acme/sealpilot-heatmap"
//! commit = "0123456789abcdef0123456789abcdef01234567"
//! version = "1.0.0"
//! category = "analytics"
//! ```
//!
//! The id is the file name. The entry pins the source; CI rebuilds from it.

use crate::diag::Diagnostic;
use crate::manifest::{self, check_id, Manifest, Profile};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

pub const CATEGORIES: &[&str] = &[
    "analytics",
    "journal",
    "risk",
    "notifications",
    "ai",
    "integrations",
    "ui",
    "utilities",
];

/// Forges whose source CI can fetch by commit and reviewers can browse.
pub const ALLOWED_FORGES: &[&str] = &["github.com", "gitlab.com", "codeberg.org"];

static COMMIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[0-9a-f]{40}|[0-9a-f]{64})$").unwrap());
static REPO_PATH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^[A-Za-z0-9](?:[A-Za-z0-9._-]{0,99})(?:/[A-Za-z0-9](?:[A-Za-z0-9._-]{0,99})){1,2}$",
    )
    .unwrap()
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub repo: String,
    pub commit: String,
    pub version: String,
    pub category: String,
}

pub fn parse(text: &str) -> Result<Entry, manifest::ParseError> {
    toml::from_str::<Entry>(text).map_err(|e| manifest::ParseError {
        message: e.message().to_string(),
        line: e.span().map(|s| manifest::line_of_offset(text, s.start)),
    })
}

/// Normalised repository URL for comparisons: lower-case host, no `.git`,
/// no trailing slash.
pub fn normalize_repo(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    let u = u.strip_suffix(".git").unwrap_or(u);
    match u.strip_prefix("https://") {
        Some(rest) => match rest.split_once('/') {
            Some((host, path)) => format!("https://{}/{}", host.to_ascii_lowercase(), path),
            None => format!("https://{}", rest.to_ascii_lowercase()),
        },
        None => u.to_string(),
    }
}

/// Lint an entry file. `file_name` is e.g. `acme.heatmap.toml`.
pub fn lint(file_name: &str, text: &str, profile: Profile) -> (Option<Entry>, Vec<Diagnostic>) {
    let mut d = Vec::new();
    let id = match file_name.strip_suffix(".toml") {
        Some(id) => id,
        None => {
            d.push(Diagnostic::error(
                "entry/file-name",
                "entry files are named <id>.toml",
            ));
            return (None, d);
        }
    };
    d.extend(check_id(id, profile));
    let entry = match parse(text) {
        Ok(e) => e,
        Err(e) => {
            d.push(Diagnostic {
                line: e.line,
                ..Diagnostic::error("entry/schema", e.message)
            });
            return (None, tag(d, file_name));
        }
    };
    match entry.repo.strip_prefix("https://") {
        None => d.push(Diagnostic::error("entry/repo", "repo must be an https URL")),
        Some(rest) => {
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            let path = path.trim_end_matches('/');
            let path = path.strip_suffix(".git").unwrap_or(path);
            if !ALLOWED_FORGES.contains(&host) {
                d.push(Diagnostic::error(
                    "entry/repo",
                    format!(
                        "repo host `{host}` is not one of {}",
                        ALLOWED_FORGES.join(", ")
                    ),
                ));
            }
            if !REPO_PATH_RE.is_match(path) {
                d.push(Diagnostic::error(
                    "entry/repo",
                    "repo must be https://<forge>/<owner>/<name> with no query or fragment",
                ));
            }
        }
    }
    if !COMMIT_RE.is_match(&entry.commit) {
        d.push(Diagnostic::error(
            "entry/commit",
            "commit must be a full lower-case commit SHA (40 or 64 hex digits), not a branch or tag",
        ));
    }
    if semver::Version::parse(&entry.version).is_err() {
        d.push(Diagnostic::error(
            "entry/version",
            format!("version `{}` is not semver", entry.version),
        ));
    }
    if !CATEGORIES.contains(&entry.category.as_str()) {
        d.push(Diagnostic::error(
            "entry/category",
            format!(
                "category `{}` is not one of {}",
                entry.category,
                CATEGORIES.join(", ")
            ),
        ));
    }
    (Some(entry), tag(d, file_name))
}

fn tag(d: Vec<Diagnostic>, file: &str) -> Vec<Diagnostic> {
    d.into_iter()
        .map(|x| x.in_file(format!("plugins/{file}")))
        .collect()
}

/// Check that the manifest at the pinned commit matches the entry.
pub fn check_against_manifest(id: &str, entry: &Entry, m: &Manifest) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    if m.id != id {
        d.push(Diagnostic::error(
            "entry/id-mismatch",
            format!(
                "plugin.toml id `{}` differs from the entry file name `{id}`",
                m.id
            ),
        ));
    }
    if m.version != entry.version {
        d.push(Diagnostic::error(
            "entry/version-mismatch",
            format!(
                "plugin.toml version `{}` differs from the entry version `{}`",
                m.version, entry.version
            ),
        ));
    }
    match &m.repository {
        Some(r) if normalize_repo(r) == normalize_repo(&entry.repo) => {}
        Some(r) => d.push(Diagnostic::error(
            "entry/repo-mismatch",
            format!(
                "plugin.toml repository `{r}` differs from the entry repo `{}`",
                entry.repo
            ),
        )),
        None => d.push(Diagnostic::error(
            "entry/repo-mismatch",
            "plugin.toml has no repository",
        )),
    }
    d
}

/// Two ids whose table prefixes collide (`a.b-c` and `a.b.c` both own
/// `p_a_b_c_*`) cannot both be listed.
pub fn prefix_collisions<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<(String, String)> {
    let mut seen: std::collections::BTreeMap<String, String> = Default::default();
    let mut out = Vec::new();
    for id in ids {
        let p = manifest::table_prefix(id);
        match seen.get(&p) {
            Some(other) if other != id => out.push((other.clone(), id.to_string())),
            _ => {
                seen.insert(p, id.to_string());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = r#"
repo = "https://github.com/acme/heatmap"
commit = "0123456789abcdef0123456789abcdef01234567"
version = "1.0.0"
category = "analytics"
"#;

    #[test]
    fn good_entry() {
        let (e, d) = lint("acme.heatmap.toml", OK, Profile::default());
        assert!(e.is_some());
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn bad_entries() {
        let (_, d) = lint("ai.heatmap.toml", OK, Profile::default());
        assert!(d.iter().any(|x| x.code == "manifest/reserved-prefix"));
        let t = OK.replace("0123456789abcdef0123456789abcdef01234567", "main");
        let (_, d) = lint("acme.heatmap.toml", &t, Profile::default());
        assert!(d.iter().any(|x| x.code == "entry/commit"));
        let t = OK.replace("github.com", "evil.example.org");
        let (_, d) = lint("acme.heatmap.toml", &t, Profile::default());
        assert!(d.iter().any(|x| x.code == "entry/repo"));
        let t = format!("{OK}extra = 1\n");
        let (_, d) = lint("acme.heatmap.toml", &t, Profile::default());
        assert!(d.iter().any(|x| x.code == "entry/schema"));
    }

    #[test]
    fn collisions() {
        let c = prefix_collisions(["a.b-c", "a.b.c", "a.d"]);
        assert_eq!(c, vec![("a.b-c".to_string(), "a.b.c".to_string())]);
    }
}
