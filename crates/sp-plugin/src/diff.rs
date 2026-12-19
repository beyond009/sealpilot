//! Permission diff between two manifest versions, with §5 risk labels.
//!
//! Exit codes (for CI):
//! - [`EXIT_SAME`] (0): no permission was added or widened;
//! - [`EXIT_WIDENED`] (10): permissions were added or widened, none high-risk;
//! - [`EXIT_WIDENED_HIGH`] (11): at least one added or widened permission is high-risk.
//!
//! Errors exit 1 (the CLI's default for failures).

use crate::diag::md_escape;
use crate::manifest::{Manifest, Permission, Risk};
use serde::Serialize;
use std::collections::BTreeMap;

pub const EXIT_SAME: i32 = 0;
pub const EXIT_WIDENED: i32 = 10;
pub const EXIT_WIDENED_HIGH: i32 = 11;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    Added,
    Widened,
    Removed,
    Narrowed,
    Unchanged,
}

#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub change: Change,
    pub permission: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    pub risk: Risk,
    pub grants: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PermDiff {
    pub id: String,
    pub old_version: Option<String>,
    pub new_version: String,
    pub lines: Vec<Line>,
    /// The `llm.purpose` text changed (it is shown at consent).
    pub llm_purpose_changed: bool,
    /// Highest risk among added or widened permissions.
    pub widened_risk: Option<Risk>,
    /// Highest risk of the new version overall.
    pub risk: Risk,
}

/// `old = None` means a first listing: everything is "added".
pub fn diff(old: Option<&Manifest>, new: &Manifest) -> PermDiff {
    let by_key = |m: &Manifest| -> BTreeMap<String, Permission> {
        m.permissions().into_iter().map(|p| (p.key(), p)).collect()
    };
    let o = old.map(by_key).unwrap_or_default();
    let n = by_key(new);
    let mut lines = Vec::new();
    for (k, p) in &n {
        let (change, previous) = match o.get(k) {
            None => (Change::Added, None),
            Some(q) if q == p => (Change::Unchanged, None),
            Some(q) => {
                if filter_widens(q, p) {
                    (Change::Widened, Some(q.to_string()))
                } else {
                    (Change::Narrowed, Some(q.to_string()))
                }
            }
        };
        lines.push(Line {
            change,
            permission: p.to_string(),
            previous,
            risk: p.risk(),
            grants: p.grants(),
        });
    }
    for (k, q) in &o {
        if !n.contains_key(k) {
            lines.push(Line {
                change: Change::Removed,
                permission: q.to_string(),
                previous: None,
                risk: q.risk(),
                grants: q.grants(),
            });
        }
    }
    let order = |c: Change| match c {
        Change::Added => 0,
        Change::Widened => 1,
        Change::Removed => 2,
        Change::Narrowed => 3,
        Change::Unchanged => 4,
    };
    lines.sort_by(|a, b| {
        order(a.change)
            .cmp(&order(b.change))
            .then(b.risk.cmp(&a.risk))
            .then(a.permission.cmp(&b.permission))
    });
    let widened_risk = lines
        .iter()
        .filter(|l| matches!(l.change, Change::Added | Change::Widened))
        .map(|l| l.risk)
        .max();
    let llm_purpose_changed = match old {
        Some(o) => {
            new.permissions.llm.used()
                && o.permissions.llm.purpose() != new.permissions.llm.purpose()
        }
        None => false,
    };
    PermDiff {
        id: new.id.clone(),
        old_version: old.map(|m| m.version.clone()),
        new_version: new.version.clone(),
        lines,
        llm_purpose_changed,
        widened_risk,
        risk: new.risk(),
    }
}

/// Same `kind:object`, different filter: an empty filter means "everything".
fn filter_widens(old: &Permission, new: &Permission) -> bool {
    if new.filter.is_empty() {
        return !old.filter.is_empty();
    }
    if old.filter.is_empty() {
        return false;
    }
    new.filter.iter().any(|(k, vals)| match old.filter.get(k) {
        None => false, // a new restriction narrows
        Some(ov) => !vals.is_subset(ov),
    }) || old.filter.keys().any(|k| !new.filter.contains_key(k))
}

impl PermDiff {
    pub fn exit_code(&self) -> i32 {
        match self.widened_risk {
            None => EXIT_SAME,
            Some(Risk::High) => EXIT_WIDENED_HIGH,
            Some(_) => EXIT_WIDENED,
        }
    }

    pub fn needs_review(&self) -> bool {
        self.widened_risk.is_some() || self.llm_purpose_changed
    }

    pub fn render_text(&self) -> String {
        let mut s = format!(
            "{} {} -> {}\n",
            self.id,
            self.old_version.as_deref().unwrap_or("(new)"),
            self.new_version
        );
        for l in &self.lines {
            let sign = match l.change {
                Change::Added => "+",
                Change::Widened => "^",
                Change::Removed => "-",
                Change::Narrowed => "v",
                Change::Unchanged => " ",
            };
            s.push_str(&format!(
                "{sign} [{:<6}] {}",
                l.risk.to_string(),
                l.permission
            ));
            if let Some(p) = &l.previous {
                s.push_str(&format!("   (was {p})"));
            }
            s.push_str(&format!("  — {}\n", l.grants));
        }
        if self.llm_purpose_changed {
            s.push_str("! llm purpose text changed (shown at consent)\n");
        }
        s.push_str(&match self.widened_risk {
            None => "no permission added or widened\n".to_string(),
            Some(r) => format!(
                "permissions widened (highest risk: {r}); full review and re-consent required\n"
            ),
        });
        s
    }

    /// Markdown for the PR comment. Manifest text is escaped; permission strings
    /// are already validated against the grammar.
    pub fn render_markdown(&self) -> String {
        let mut s = String::new();
        s.push_str(&format!(
            "### Permissions: `{}` {} → {}\n\n",
            self.id,
            self.old_version
                .as_deref()
                .map(md_escape)
                .unwrap_or_else(|| "(first listing)".into()),
            md_escape(&self.new_version)
        ));
        if self.lines.is_empty() {
            s.push_str("No permissions requested.\n");
        } else {
            s.push_str("| change | permission | risk | grants |\n|---|---|---|---|\n");
            for l in &self.lines {
                let change = match l.change {
                    Change::Added => "**added**",
                    Change::Widened => "**widened**",
                    Change::Removed => "removed",
                    Change::Narrowed => "narrowed",
                    Change::Unchanged => "unchanged",
                };
                let risk = match l.risk {
                    Risk::High => "🔴 high",
                    Risk::Medium => "🟠 medium",
                    Risk::Low => "🟢 low",
                };
                let mut perm = format!("`{}`", l.permission);
                if let Some(p) = &l.previous {
                    perm.push_str(&format!(" (was `{p}`)"));
                }
                s.push_str(&format!(
                    "| {change} | {perm} | {risk} | {} |\n",
                    l.grants.replace('|', "\\|")
                ));
            }
        }
        if self.llm_purpose_changed {
            s.push_str("\n⚠️ The `llm.purpose` text changed; it is shown at consent.\n");
        }
        s.push('\n');
        s.push_str(&match self.widened_risk {
            None => "No permission was added or widened.\n".to_string(),
            Some(Risk::High) => "**High-risk permissions added or widened: two reviewers must approve, and installed users re-consent.**\n".to_string(),
            Some(r) => format!("Permissions added or widened (highest: {r}): full review; installed users re-consent.\n"),
        });
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::parse;

    fn m(perms: &str) -> Manifest {
        parse(&format!(
            r#"
id = "acme.x"
name = {{ zh = "x", en = "x" }}
description = {{ zh = "x", en = "x" }}
version = "1.0.0"
api = "1"
kind = "wasm"
[permissions]
{perms}
"#
        ))
        .unwrap()
    }

    #[test]
    fn filter_widening() {
        let a = m(r#"read = ["trades{accounts=[a]}"]"#);
        let b = m(r#"read = ["trades"]"#);
        let c = m(r#"read = ["trades{accounts=[a,b]}"]"#);
        assert_eq!(diff(Some(&a), &b).lines[0].change, Change::Widened);
        assert_eq!(diff(Some(&b), &a).lines[0].change, Change::Narrowed);
        assert_eq!(diff(Some(&a), &c).lines[0].change, Change::Widened);
        assert_eq!(diff(Some(&c), &a).lines[0].change, Change::Narrowed);
    }
}
