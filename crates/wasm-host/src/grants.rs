//! The permissions a plugin holds, in the grammar of RFC 0001, section 5:
//! `kind:object[{filter}]`.
//!
//! Parsing is strict: an unknown kind, object or filter is an error, so a
//! typo in a manifest can never silently widen or narrow a grant.

use std::collections::BTreeSet;
use std::fmt;
use std::net::IpAddr;

use serde::Serialize;

/// Objects `read:` may name.
const READ_OBJECTS: [&str; 9] = [
    "trades",
    "notes",
    "tags",
    "plans",
    "health",
    "checkins",
    "rules",
    "accounts",
    "accounts.labels",
];
/// Objects `write:` may name.
const WRITE_OBJECTS: [&str; 3] = ["rules", "notes", "plans"];

/// Which mount a route request came through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteKind {
    /// `/api/p/<id>/`, owner session required.
    Api,
    /// `/hook/<id>/`, public with token, body cap and rate limit.
    Hook,
}

impl RouteKind {
    pub fn name(self) -> &'static str {
        match self {
            RouteKind::Api => "api",
            RouteKind::Hook => "hook",
        }
    }
}

/// One permission.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Permission {
    /// `read:<object>`, with an optional `{accounts=[..]}` filter on trades.
    Read {
        object: String,
        accounts: Option<BTreeSet<String>>,
    },
    /// `write:<object>`.
    Write { object: String },
    /// `secrets:sign:<scope>`: the kernel signs with secrets under `<scope>`.
    SecretsSign { scope: String },
    /// `secrets:llm`: provider plugins only.
    SecretsLlm,
    /// `llm:use`.
    LlmUse,
    /// `notify:send`.
    NotifySend,
    /// `net:<host>[:<port>]`; `*.example.com` matches subdomains only.
    Net { host: String, port: Option<u16> },
    /// `route:api` or `route:hook`.
    Route(RouteKind),
    /// `ui:<slot>`.
    Ui { slot: String },
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Permission::Read { object, accounts } => {
                write!(f, "read:{object}")?;
                if let Some(accounts) = accounts {
                    let list: Vec<&str> = accounts.iter().map(String::as_str).collect();
                    write!(f, "{{accounts=[{}]}}", list.join(","))?;
                }
                Ok(())
            }
            Permission::Write { object } => write!(f, "write:{object}"),
            Permission::SecretsSign { scope } => write!(f, "secrets:sign:{scope}"),
            Permission::SecretsLlm => f.write_str("secrets:llm"),
            Permission::LlmUse => f.write_str("llm:use"),
            Permission::NotifySend => f.write_str("notify:send"),
            Permission::Net { host, port: None } => write!(f, "net:{host}"),
            Permission::Net {
                host,
                port: Some(p),
            } => write!(f, "net:{host}:{p}"),
            Permission::Route(kind) => write!(f, "route:{}", kind.name()),
            Permission::Ui { slot } => write!(f, "ui:{slot}"),
        }
    }
}

/// A permission string that does not parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("bad permission `{input}`: {reason}")]
pub struct GrantError {
    pub input: String,
    pub reason: String,
}

fn bad(input: &str, reason: impl Into<String>) -> GrantError {
    GrantError {
        input: input.to_string(),
        reason: reason.into(),
    }
}

fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_')
        })
}

impl Permission {
    /// Parses one permission string.
    pub fn parse(input: &str) -> Result<Permission, GrantError> {
        let s = input.trim();
        let (head, filter) = match s.find('{') {
            Some(i) => {
                let f = s[i..]
                    .strip_prefix('{')
                    .and_then(|f| f.strip_suffix('}'))
                    .ok_or_else(|| bad(input, "unbalanced `{`"))?;
                (&s[..i], Some(f))
            }
            None => (s, None),
        };
        let (kind, object) = head
            .split_once(':')
            .ok_or_else(|| bad(input, "expected `kind:object`"))?;
        if filter.is_some() && !(kind == "read" && object == "trades") {
            return Err(bad(input, "only read:trades takes a filter"));
        }
        let perm = match kind {
            "read" => {
                if !READ_OBJECTS.contains(&object) {
                    return Err(bad(input, format!("unknown read object `{object}`")));
                }
                let accounts = filter.map(|f| parse_accounts(input, f)).transpose()?;
                Permission::Read {
                    object: object.to_string(),
                    accounts,
                }
            }
            "write" => {
                if !WRITE_OBJECTS.contains(&object) {
                    return Err(bad(input, format!("unknown write object `{object}`")));
                }
                Permission::Write {
                    object: object.to_string(),
                }
            }
            "secrets" => match object.split_once(':') {
                Some(("sign", scope)) if is_token(scope) && !scope.contains(':') => {
                    Permission::SecretsSign {
                        scope: scope.to_string(),
                    }
                }
                None if object == "llm" => Permission::SecretsLlm,
                _ => return Err(bad(input, "expected secrets:sign:<scope> or secrets:llm")),
            },
            "llm" if object == "use" => Permission::LlmUse,
            "notify" if object == "send" => Permission::NotifySend,
            "net" => parse_net(input, object)?,
            "route" => match object {
                "api" => Permission::Route(RouteKind::Api),
                "hook" => Permission::Route(RouteKind::Hook),
                _ => return Err(bad(input, "expected route:api or route:hook")),
            },
            "ui" if is_token(object) => Permission::Ui {
                slot: object.to_string(),
            },
            _ => {
                return Err(bad(
                    input,
                    format!("unknown permission kind `{kind}:{object}`"),
                ))
            }
        };
        Ok(perm)
    }
}

fn parse_accounts(input: &str, filter: &str) -> Result<BTreeSet<String>, GrantError> {
    let (key, value) = filter
        .split_once('=')
        .ok_or_else(|| bad(input, "expected {accounts=[..]}"))?;
    if key.trim() != "accounts" {
        return Err(bad(input, format!("unknown filter `{}`", key.trim())));
    }
    let list = value
        .trim()
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .ok_or_else(|| bad(input, "accounts must be a [list]"))?;
    let mut out = BTreeSet::new();
    for item in list.split(',') {
        let item = item.trim().trim_matches('"');
        if item.is_empty() {
            continue;
        }
        if item
            .chars()
            .any(|c| c.is_control() || matches!(c, '[' | ']' | '{' | '}' | '"'))
        {
            return Err(bad(input, "bad account id"));
        }
        out.insert(item.to_string());
    }
    if out.is_empty() {
        return Err(bad(
            input,
            "an empty account filter grants nothing; drop the permission instead",
        ));
    }
    Ok(out)
}

fn parse_net(input: &str, object: &str) -> Result<Permission, GrantError> {
    let (host, port) = match object.rsplit_once(':') {
        Some((h, p)) => (
            h,
            Some(p.parse::<u16>().map_err(|_| bad(input, "bad port"))?),
        ),
        None => (object, None),
    };
    let host = host.to_ascii_lowercase();
    let bare = host.strip_prefix("*.").unwrap_or(&host);
    let valid_label = |l: &str| {
        !l.is_empty() && l.len() <= 63 && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if bare.is_empty()
        || bare.len() > 253
        || !bare.split('.').all(valid_label)
        || !bare.contains('.')
    {
        return Err(bad(
            input,
            "net needs a DNS host name such as api.example.com",
        ));
    }
    if bare.parse::<IpAddr>().is_ok()
        || bare
            .split('.')
            .all(|l| l.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(bad(input, "net takes host names, not IP addresses"));
    }
    if port == Some(0) {
        return Err(bad(input, "bad port"));
    }
    Ok(Permission::Net { host, port })
}

/// What `read:trades` allows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TradeScope {
    /// `None`: every account. `Some`: only these.
    pub accounts: Option<BTreeSet<String>>,
    /// `read:accounts.labels` is held: real labels may be shown.
    pub labels: bool,
}

/// The permissions one plugin holds, plus the events it may emit
/// (`[events] emit` in its manifest).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Grants {
    perms: BTreeSet<Permission>,
    emit: BTreeSet<String>,
}

impl Grants {
    /// No permissions at all. Logging, the clock and the plugin's own KV
    /// store need none.
    pub fn none() -> Grants {
        Grants::default()
    }

    /// Parses permission strings, failing on the first bad one.
    pub fn parse<I, S>(perms: I) -> Result<Grants, GrantError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let perms = perms
            .into_iter()
            .map(|p| Permission::parse(p.as_ref()))
            .collect::<Result<_, _>>()?;
        Ok(Grants {
            perms,
            emit: BTreeSet::new(),
        })
    }

    /// Adds events the plugin may emit, as `name@version`.
    pub fn with_emit<I, S>(mut self, events: I) -> Result<Grants, GrantError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for ev in events {
            let ev = ev.as_ref();
            let (name, version) = ev
                .split_once('@')
                .ok_or_else(|| bad(ev, "events are written name@version"))?;
            if !is_token(name) || version.parse::<u32>().is_err() {
                return Err(bad(ev, "events are written name@version"));
            }
            self.emit.insert(ev.to_string());
        }
        Ok(self)
    }

    /// Every permission held.
    pub fn permissions(&self) -> impl Iterator<Item = &Permission> {
        self.perms.iter()
    }

    /// Whether this exact permission is held.
    pub fn has(&self, perm: &Permission) -> bool {
        self.perms.contains(perm)
    }

    /// What `read:trades` allows, if held. Several `read:trades` grants
    /// union; an unfiltered one wins.
    pub fn trade_scope(&self) -> Option<TradeScope> {
        let mut found = false;
        let mut accounts: Option<BTreeSet<String>> = Some(BTreeSet::new());
        for p in &self.perms {
            if let Permission::Read {
                object,
                accounts: a,
            } = p
            {
                if object == "trades" {
                    found = true;
                    match (a, accounts.as_mut()) {
                        (None, _) => accounts = None,
                        (Some(a), Some(acc)) => acc.extend(a.iter().cloned()),
                        (Some(_), None) => {}
                    }
                }
            }
        }
        found.then(|| TradeScope {
            accounts,
            labels: self.perms.contains(&Permission::Read {
                object: "accounts.labels".into(),
                accounts: None,
            }),
        })
    }

    /// Whether `https://<host>:<port>` may be fetched. `port` is the
    /// effective port; 443 is allowed by a grant without a port.
    pub fn allows_net(&self, host: &str, port: u16) -> bool {
        let host = host.to_ascii_lowercase();
        let host = host.trim_end_matches('.');
        self.perms.iter().any(|p| match p {
            Permission::Net { host: h, port: gp } => {
                let port_ok = gp.unwrap_or(443) == port;
                let host_ok = match h.strip_prefix("*.") {
                    Some(suffix) => host
                        .strip_suffix(suffix)
                        .is_some_and(|rest| rest.len() > 1 && rest.ends_with('.')),
                    None => h == host,
                };
                port_ok && host_ok
            }
            _ => false,
        })
    }

    /// Whether the vault secret `reference` (`<scope>:<name>` or `<scope>`)
    /// may be opened.
    pub fn allows_secret(&self, reference: &str) -> bool {
        let scope = reference.split_once(':').map_or(reference, |(s, _)| s);
        self.perms.contains(&Permission::SecretsSign {
            scope: scope.to_string(),
        })
    }

    pub fn allows_llm(&self) -> bool {
        self.perms.contains(&Permission::LlmUse)
    }

    pub fn allows_notify(&self) -> bool {
        self.perms.contains(&Permission::NotifySend)
    }

    pub fn allows_route(&self, kind: RouteKind) -> bool {
        self.perms.contains(&Permission::Route(kind))
    }

    /// Whether `name@version` is in the plugin's emit list.
    pub fn allows_emit(&self, name: &str, version: u32) -> bool {
        self.emit.contains(&format!("{name}@{version}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_rfc_table() {
        for p in [
            "read:trades",
            "read:trades{accounts=[a1,b2]}",
            "read:notes",
            "read:accounts.labels",
            "write:rules",
            "secrets:sign:exchange",
            "secrets:llm",
            "llm:use",
            "notify:send",
            "net:api.example.com",
            "net:*.example.com",
            "net:api.example.com:8443",
            "route:api",
            "route:hook",
            "ui:dashboard.card",
        ] {
            let parsed = Permission::parse(p).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(parsed.to_string(), p);
        }
    }

    #[test]
    fn rejects_unknowns() {
        for p in [
            "read:everything",
            "write:trades",
            "trade:place",
            "secrets:plain:exchange",
            "net:10.0.0.1",
            "net:localhost",
            "net:*.com.",
            "net:api.example.com:0",
            "read:notes{accounts=[a]}",
            "read:trades{owner=[a]}",
            "read:trades{accounts=[]}",
            "route:admin",
            "llm:train",
            "",
        ] {
            assert!(Permission::parse(p).is_err(), "{p} should not parse");
        }
    }

    #[test]
    fn net_matching() {
        let g = Grants::parse([
            "net:api.example.com",
            "net:*.hooks.example.org",
            "net:alt.example.net:8443",
        ])
        .unwrap();
        assert!(g.allows_net("api.example.com", 443));
        assert!(g.allows_net("API.example.com.", 443));
        assert!(!g.allows_net("api.example.com", 80));
        assert!(!g.allows_net("evil.example.com", 443));
        assert!(!g.allows_net("xapi.example.com", 443));
        assert!(g.allows_net("a.hooks.example.org", 443));
        assert!(!g.allows_net("hooks.example.org", 443));
        assert!(!g.allows_net("evilhooks.example.org", 443));
        assert!(g.allows_net("alt.example.net", 8443));
        assert!(!g.allows_net("alt.example.net", 443));
    }

    #[test]
    fn trade_scopes() {
        assert_eq!(Grants::none().trade_scope(), None);
        let g = Grants::parse(["read:trades{accounts=[a]}", "read:trades{accounts=[b]}"]).unwrap();
        let s = g.trade_scope().unwrap();
        assert_eq!(
            s.accounts.unwrap().into_iter().collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert!(!s.labels);
        let g = Grants::parse([
            "read:trades{accounts=[a]}",
            "read:trades",
            "read:accounts.labels",
        ])
        .unwrap();
        let s = g.trade_scope().unwrap();
        assert_eq!(s.accounts, None);
        assert!(s.labels);
    }

    #[test]
    fn secrets_and_events() {
        let g = Grants::parse(["secrets:sign:exchange"])
            .unwrap()
            .with_emit(["checkin.saved@1"])
            .unwrap();
        assert!(g.allows_secret("exchange:acc-1"));
        assert!(g.allows_secret("exchange"));
        assert!(!g.allows_secret("llm:openai"));
        assert!(!g.allows_secret("exchangex:acc"));
        assert!(g.allows_emit("checkin.saved", 1));
        assert!(!g.allows_emit("checkin.saved", 2));
        assert!(Grants::none().with_emit(["nope"]).is_err());
    }
}
