//! Permissions (RFC §5): grammar `kind:object[{filter}]` and the parsed [`Grants`] of one plugin.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::Serialize;

use crate::error::KernelError;

/// Objects that `read:` may name.
pub const READ_OBJECTS: &[&str] = &[
    "trades",
    "notes",
    "tags",
    "plans",
    "health",
    "checkins",
    "rules",
    "accounts",
    "accounts.labels",
    "alerts",
];
/// Objects that `write:` may name.
/// `write:trades` is held only by the official plugins in [`crate::TRADE_WRITERS`] (see `trade_write`).
pub const WRITE_OBJECTS: &[&str] = &["rules", "notes", "plans", "alerts", "health", "trades"];
/// UI slots v1 (RFC §8).
pub const UI_SLOTS: &[&str] = &[
    "nav.page",
    "ai.tab",
    "dashboard.card",
    "trade.panel",
    "live.banner",
    "live.action",
    "live.position",
    "live.section",
    "settings.section",
    "plugins.detail.section",
    "plugins.detail.badge",
    "alert.action",
    // The trial page's sections (sealpilot.trial renders it; sealpilot.bench fills it). Added for P4.
    "trial.section",
    "accounts.exchange",
];

/// How risky a permission is, as shown to the owner at consent time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Low,
    Medium,
    High,
}

/// Which kind of route a plugin may mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteKind {
    /// `/api/p/<id>/`, behind the owner's session.
    Api,
    /// `/hook/<id>/`, public, behind a token, a body cap and a rate limit.
    Hook,
}

/// One permission. There is deliberately no `trade:*` kind: the kernel has no order API.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Permission {
    /// `read:<object>`, `read:trades{accounts=[..]}` narrows trades to some accounts.
    Read {
        object: String,
        accounts: Option<Vec<String>>,
    },
    /// `write:<object>`.
    Write { object: String },
    /// `secrets:sign:exchange`.
    SignExchange,
    /// `secrets:llm`.
    SecretsLlm,
    /// `llm:use`.
    LlmUse,
    /// `notify:send`.
    NotifySend,
    /// `net:<host>`; `*.example.com` covers subdomains only.
    Net { host: String },
    /// `route:api` / `route:hook`.
    Route { route: RouteKind },
    /// `ui:<slot>`.
    Ui { slot: String },
}

impl Permission {
    /// Parses one permission in the `kind:object[{filter}]` grammar.
    pub fn parse(s: &str) -> Result<Permission, KernelError> {
        let bad = |why: &str| KernelError::InvalidManifest(format!("permission `{s}`: {why}"));
        let s = s.trim();
        let (kind, rest) = s
            .split_once(':')
            .ok_or_else(|| bad("expected kind:object"))?;
        let (object, filter) = match rest.find('{') {
            Some(i) => {
                let f = rest[i + 1..]
                    .strip_suffix('}')
                    .ok_or_else(|| bad("unclosed filter"))?;
                (&rest[..i], Some(f))
            }
            None => (rest, None),
        };
        if object.is_empty() {
            return Err(bad("empty object"));
        }
        if filter.is_some() && !(kind == "read" && object == "trades") {
            return Err(bad("only read:trades takes a filter"));
        }
        let perm = match kind {
            "read" => {
                if !READ_OBJECTS.contains(&object) {
                    return Err(bad("unknown read object"));
                }
                let accounts = match filter {
                    Some(f) => Some(parse_accounts_filter(f).map_err(|e| bad(&e))?),
                    None => None,
                };
                Permission::Read {
                    object: object.to_string(),
                    accounts,
                }
            }
            "write" => {
                if !WRITE_OBJECTS.contains(&object) {
                    return Err(bad("unknown write object"));
                }
                Permission::Write {
                    object: object.to_string(),
                }
            }
            "secrets" => match object {
                "sign:exchange" => Permission::SignExchange,
                "llm" => Permission::SecretsLlm,
                _ => return Err(bad("secrets takes sign:exchange or llm")),
            },
            "llm" if object == "use" => Permission::LlmUse,
            "notify" if object == "send" => Permission::NotifySend,
            "net" => {
                validate_host_pattern(object).map_err(|e| bad(&e))?;
                Permission::Net {
                    host: object.to_ascii_lowercase(),
                }
            }
            "route" => match object {
                "api" => Permission::Route {
                    route: RouteKind::Api,
                },
                "hook" => Permission::Route {
                    route: RouteKind::Hook,
                },
                _ => return Err(bad("route takes api or hook")),
            },
            "ui" => {
                if !UI_SLOTS.contains(&object) {
                    return Err(bad("unknown UI slot"));
                }
                Permission::Ui {
                    slot: object.to_string(),
                }
            }
            "trade" | "order" => {
                return Err(bad(
                    "there is no order permission; the kernel has no order API",
                ))
            }
            _ => return Err(bad("unknown kind")),
        };
        Ok(perm)
    }

    /// The risk label from the RFC table.
    pub fn risk(&self) -> Risk {
        match self {
            Permission::Read { object, .. } if object == "accounts.labels" => Risk::High,
            Permission::Read { .. } | Permission::LlmUse => Risk::Medium,
            Permission::Write { object } if object == "rules" || object == "trades" => Risk::High,
            Permission::Write { .. } => Risk::Medium,
            Permission::SignExchange | Permission::SecretsLlm | Permission::Net { .. } => {
                Risk::High
            }
            Permission::NotifySend | Permission::Ui { .. } => Risk::Low,
            Permission::Route {
                route: RouteKind::Api,
            } => Risk::Medium,
            Permission::Route {
                route: RouteKind::Hook,
            } => Risk::High,
        }
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Permission::Read {
                object,
                accounts: None,
            } => write!(f, "read:{object}"),
            Permission::Read {
                object,
                accounts: Some(a),
            } => write!(f, "read:{object}{{accounts=[{}]}}", a.join(",")),
            Permission::Write { object } => write!(f, "write:{object}"),
            Permission::SignExchange => f.write_str("secrets:sign:exchange"),
            Permission::SecretsLlm => f.write_str("secrets:llm"),
            Permission::LlmUse => f.write_str("llm:use"),
            Permission::NotifySend => f.write_str("notify:send"),
            Permission::Net { host } => write!(f, "net:{host}"),
            Permission::Route {
                route: RouteKind::Api,
            } => f.write_str("route:api"),
            Permission::Route {
                route: RouteKind::Hook,
            } => f.write_str("route:hook"),
            Permission::Ui { slot } => write!(f, "ui:{slot}"),
        }
    }
}

fn parse_accounts_filter(f: &str) -> Result<Vec<String>, String> {
    let (key, value) = f.split_once('=').ok_or("filter must be accounts=[..]")?;
    if key.trim() != "accounts" {
        return Err("the only filter key is accounts".into());
    }
    let inner = value
        .trim()
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .ok_or("accounts takes a [list]")?;
    let mut out = Vec::new();
    for item in inner.split(',') {
        let item = item.trim().trim_matches('"');
        if item.is_empty() {
            continue;
        }
        if !item
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(format!("bad account id `{item}`"));
        }
        out.push(item.to_string());
    }
    if out.is_empty() {
        return Err("accounts list is empty".into());
    }
    Ok(out)
}

/// A DNS host name, optionally with a leading `*.`; no scheme, port, path or IP literal.
pub(crate) fn validate_host_pattern(p: &str) -> Result<(), String> {
    let host = p.strip_prefix("*.").unwrap_or(p);
    if host.is_empty() || host.len() > 253 {
        return Err("bad host length".into());
    }
    if host.parse::<std::net::IpAddr>().is_ok() {
        return Err("IP literals are not allowed; name a host".into());
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return Err("host needs a domain".into());
    }
    for l in labels {
        let ok = !l.is_empty()
            && l.len() <= 63
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !l.starts_with('-')
            && !l.ends_with('-');
        if !ok {
            return Err(format!("bad host label `{l}`"));
        }
    }
    Ok(())
}

/// The parsed permissions of one plugin.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Grants {
    perms: BTreeSet<Permission>,
    #[serde(skip)]
    read: BTreeMap<String, Option<Vec<String>>>,
    #[serde(skip)]
    net: Vec<String>,
}

impl Grants {
    /// Grants from a list of permission strings.
    pub fn parse<S: AsRef<str>>(list: &[S]) -> Result<Grants, KernelError> {
        let mut g = Grants::default();
        for s in list {
            g.insert(Permission::parse(s.as_ref())?);
        }
        Ok(g)
    }

    pub(crate) fn insert(&mut self, p: Permission) {
        match &p {
            Permission::Read { object, accounts } => {
                // An unfiltered grant wins over a filtered one; two filters merge.
                let entry = self
                    .read
                    .entry(object.clone())
                    .or_insert_with(|| accounts.clone());
                match (entry.as_mut(), accounts) {
                    (Some(have), Some(more)) => {
                        for a in more {
                            if !have.contains(a) {
                                have.push(a.clone());
                            }
                        }
                    }
                    (Some(_), None) => *entry = None,
                    _ => {}
                }
            }
            Permission::Net { host } => self.net.push(host.clone()),
            _ => {}
        }
        self.perms.insert(p);
    }

    /// Every granted permission.
    pub fn iter(&self) -> impl Iterator<Item = &Permission> {
        self.perms.iter()
    }

    /// True when the exact permission is granted. Use [`Grants::allows_read`] and [`Grants::allows_host`] for
    /// filtered reads and host patterns.
    pub fn has(&self, p: &Permission) -> bool {
        match p {
            Permission::Read { object, accounts } => match accounts {
                None => self.allows_read(object, None),
                Some(list) => list.iter().all(|a| self.allows_read(object, Some(a))),
            },
            Permission::Net { host } => self.allows_host(host),
            other => self.perms.contains(other),
        }
    }

    /// May the plugin read `object`, optionally for one account? An account filter on the grant limits reads to
    /// those accounts, and an unscoped read (`account = None`) is then refused.
    pub fn allows_read(&self, object: &str, account: Option<&str>) -> bool {
        match self.read.get(object) {
            None => false,
            Some(None) => true,
            Some(Some(accounts)) => account.is_some_and(|a| accounts.iter().any(|x| x == a)),
        }
    }

    /// The account filter on `read:trades`, if any.
    pub fn trade_accounts(&self) -> Option<&[String]> {
        self.read.get("trades").and_then(|f| f.as_deref())
    }

    /// May the plugin connect to `host`? Exact match, or a `*.suffix` pattern for a strict subdomain.
    pub fn allows_host(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.net.iter().any(|p| match p.strip_prefix("*.") {
            Some(suffix) => {
                host.len() > suffix.len() + 1 && host.ends_with(suffix) && {
                    let cut = host.len() - suffix.len();
                    host.as_bytes()[cut - 1] == b'.'
                }
            }
            None => *p == host,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.perms.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grammar_round_trips() {
        for s in [
            "read:trades",
            "read:trades{accounts=[1,2]}",
            "read:accounts.labels",
            "write:rules",
            "secrets:sign:exchange",
            "secrets:llm",
            "llm:use",
            "notify:send",
            "net:api.example.com",
            "net:*.example.com",
            "route:api",
            "route:hook",
            "ui:ai.tab",
        ] {
            let p = Permission::parse(s).unwrap();
            assert_eq!(p.to_string(), s);
        }
    }

    #[test]
    fn grammar_rejects() {
        for s in [
            "trade:place",
            "order:any",
            "read:secrets",
            "write:fills",
            "secrets:sign:wallet",
            "llm:admin",
            "notify:all",
            "net:http://x.com",
            "net:127.0.0.1",
            "net:localhost",
            "net:a..b",
            "route:admin",
            "ui:nowhere",
            "read:notes{accounts=[1]}",
            "read:trades{accounts=[]}",
            "read:trades{user=[1]}",
            "read:trades{accounts=[1]",
            "nocolon",
            "read:",
        ] {
            assert!(Permission::parse(s).is_err(), "{s} should be rejected");
        }
    }

    #[test]
    fn read_filters() {
        let g = Grants::parse(&["read:trades{accounts=[1,2]}", "read:notes"]).unwrap();
        assert!(g.allows_read("trades", Some("1")));
        assert!(!g.allows_read("trades", Some("3")));
        assert!(!g.allows_read("trades", None));
        assert!(g.allows_read("notes", None));
        assert!(!g.allows_read("tags", None));
        assert_eq!(
            g.trade_accounts(),
            Some(&["1".to_string(), "2".to_string()][..])
        );
        let wide = Grants::parse(&["read:trades{accounts=[1]}", "read:trades"]).unwrap();
        assert!(wide.allows_read("trades", None));
    }

    #[test]
    fn host_patterns() {
        let g = Grants::parse(&["net:api.example.com", "net:*.cdn.example.org"]).unwrap();
        assert!(g.allows_host("api.example.com"));
        assert!(g.allows_host("API.Example.com."));
        assert!(!g.allows_host("evil-api.example.com"));
        assert!(!g.allows_host("example.com"));
        assert!(g.allows_host("a.cdn.example.org"));
        assert!(g.allows_host("a.b.cdn.example.org"));
        assert!(!g.allows_host("cdn.example.org"));
        assert!(!g.allows_host("xcdn.example.org"));
    }

    #[test]
    fn risk_labels() {
        assert_eq!(Permission::parse("route:hook").unwrap().risk(), Risk::High);
        assert_eq!(Permission::parse("ui:ai.tab").unwrap().risk(), Risk::Low);
        assert_eq!(
            Permission::parse("read:accounts.labels").unwrap().risk(),
            Risk::High
        );
    }
}
