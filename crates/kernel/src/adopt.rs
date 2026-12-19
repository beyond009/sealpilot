//! Adopted app tables (RFC §11): existing tables stay where they are, and an official plugin is given read-only
//! access to *its own rows*, through the kernel, without any data migration.
//!
//! A plugin declares `[storage] adopt = ["channels"]`. The kernel keeps a fixed catalog of adoptable baseline
//! tables (migrations 0001–0016 are frozen, so the kernel may know them) that says, per table:
//!
//! - which rows belong to which plugin (`channels` rows of `kind = 'telegram'` belong to `notify.telegram`);
//! - which plain columns the owner may read (`id`, `kind`, `label`, `enabled`, `created_at`);
//! - the sealed column, and which fields of the sealed JSON are *public* to the owner (a Telegram `chat_id`)
//!   and which are *secret* (the bot token). Secret fields never reach any plugin: the plugin gets a
//!   [`SecretRef`] (`adopted/channels/3/bot_token`) and the kernel attaches the value to an egress request,
//!   an SMTP login or a Web Push message.
//!
//! Plugin SQL never touches an adopted table (the SQLite authorizer still confines [`crate::PluginDb`] to
//! `p_<id>__*`); rows come from [`Adopted::rows`], which the kernel queries with the owner filter applied.
//!
//! The app opens sealed values: it wraps its secret backend in [`SealedRows`] with its sealer ([`SealOps`]).

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};

use crate::bus::Event;
use crate::ctx::Ctx;
use crate::error::{KernelError, Result};
use crate::vault::{SecretBackend, SecretBytes, SecretRef};

/// `adopted.changed@1`: the app changed rows of an adopted table (a channel added, removed or toggled). Owners
/// refresh what they built from those rows. The app emits it with [`crate::Kernel::emit`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdoptedChanged {
    pub table: String,
}

impl Event for AdoptedChanged {
    const NAME: &'static str = "adopted.changed";
    const VERSION: u32 = 1;
}

/// The fields of one channel kind's sealed JSON.
pub(crate) struct KindFields {
    pub kind: &'static str,
    /// Fields the owning plugin may read in plain text.
    pub public: &'static [&'static str],
    /// Fields only the kernel reads, to attach them.
    pub secret: &'static [&'static str],
}

pub(crate) enum Owner {
    /// Each row belongs to `<prefix><kind column>`; the sealed value is a JSON object read field by field.
    ByKind {
        column: &'static str,
        prefix: &'static str,
        kinds: &'static [KindFields],
    },
    /// Rows belong to one plugin (all rows, or those whose key is listed); the sealed value is used whole.
    Plugin {
        id: &'static str,
        keys: Option<&'static [&'static str]>,
    },
}

pub(crate) struct Rule {
    pub table: &'static str,
    /// The key column (`id`, or `key` for `settings`).
    pub key: &'static str,
    pub key_is_int: bool,
    /// Plain columns the owner may read.
    pub columns: &'static [&'static str],
    /// The sealed column.
    pub sealed: &'static str,
    /// The sealer context (associated data) of a row, as the app sealed it.
    pub context: fn(&str) -> String,
    pub owner: Owner,
}

/// The adoptable tables. Adding one is a kernel change, reviewed like any other.
pub(crate) static CATALOG: &[Rule] = &[
    Rule {
        table: "channels",
        key: "id",
        key_is_int: true,
        columns: &["id", "kind", "label", "enabled", "created_at"],
        sealed: "secret",
        context: |k| format!("channel:{k}"),
        owner: Owner::ByKind {
            column: "kind",
            prefix: "notify.",
            kinds: &[
                KindFields {
                    kind: "telegram",
                    public: &["chat_id"],
                    secret: &["bot_token"],
                },
                KindFields {
                    kind: "discord",
                    public: &[],
                    secret: &["webhook_url"],
                },
                KindFields {
                    kind: "wecom",
                    public: &[],
                    secret: &["webhook_url"],
                },
                KindFields {
                    kind: "serverchan",
                    public: &[],
                    secret: &["send_key"],
                },
                KindFields {
                    kind: "pushplus",
                    public: &[],
                    secret: &["token"],
                },
                KindFields {
                    kind: "resend",
                    public: &["from", "to"],
                    secret: &["api_key"],
                },
                KindFields {
                    kind: "email",
                    public: &["smtp_host", "smtp_port", "username", "from", "to"],
                    secret: &["password"],
                },
            ],
        },
    },
    Rule {
        table: "push_subscriptions",
        key: "id",
        key_is_int: true,
        columns: &["id", "label", "created_at"],
        sealed: "secret",
        context: |k| format!("push:{k}"),
        owner: Owner::Plugin {
            id: "notify.webpush",
            keys: None,
        },
    },
    Rule {
        table: "settings",
        key: "key",
        key_is_int: false,
        columns: &["key"],
        sealed: "value",
        context: |k| k.to_string(),
        owner: Owner::Plugin {
            id: "notify.webpush",
            keys: Some(&["vapid"]),
        },
    },
];

pub(crate) fn rule(table: &str) -> Option<&'static Rule> {
    CATALOG.iter().find(|r| r.table == table)
}

/// Checks a manifest's `adopt` entry: the table is adoptable and this plugin can own rows of it.
pub(crate) fn check_claim(plugin: &str, table: &str) -> std::result::Result<(), String> {
    let Some(r) = rule(table) else {
        return Err(format!("`{table}` is not an adoptable table"));
    };
    match &r.owner {
        Owner::ByKind { prefix, kinds, .. } => {
            let kind = plugin.strip_prefix(prefix).unwrap_or("");
            if kinds.iter().any(|k| k.kind == kind) {
                Ok(())
            } else {
                Err(format!(
                    "rows of `{table}` belong to {prefix}<kind> plugins; `{plugin}` owns none"
                ))
            }
        }
        Owner::Plugin { id, .. } if *id == plugin => Ok(()),
        Owner::Plugin { id, .. } => Err(format!("`{table}` is adopted by {id} only")),
    }
}

/// The `[storage] adopt` entries the plugin's SQL may name: all but the catalog tables, which are only ever
/// read through [`Adopted`] (their sealed columns must not reach plugin SQL).
pub(crate) fn sql_tables(adopt: &[String]) -> Vec<String> {
    adopt
        .iter()
        .filter(|t| rule(t).is_none())
        .cloned()
        .collect()
}

/// The names recorded in the kernel's ownership map (`kernel_table_owner`) for a plugin's `adopt` entries. A
/// catalog table shared by row is recorded with its row filter, so each owner has its own entry:
/// `channels{kind=telegram}`, `settings{key=vapid}`; other tables by name.
pub(crate) fn owner_claims(plugin: &str, adopt: &[String]) -> Vec<String> {
    adopt
        .iter()
        .map(|t| match rule(t).map(|r| &r.owner) {
            Some(Owner::ByKind { column, prefix, .. }) => {
                format!(
                    "{t}{{{column}={}}}",
                    plugin.strip_prefix(prefix).unwrap_or("")
                )
            }
            Some(Owner::Plugin { keys: Some(ks), .. }) => {
                format!(
                    "{t}{{{}={}}}",
                    rule(t).map(|r| r.key).unwrap_or("key"),
                    ks.join(",")
                )
            }
            _ => t.clone(),
        })
        .collect()
}

/// A parsed `adopted/<table>/<key>[/<field>]` ref.
pub(crate) struct AdoptedRef<'a> {
    pub rule: &'static Rule,
    pub key: &'a str,
    pub field: Option<&'a str>,
}

fn valid_key(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 64
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub(crate) fn parse_ref(r: &SecretRef) -> Option<AdoptedRef<'_>> {
    let mut it = r.path().split('/');
    if it.next()? != "adopted" {
        return None;
    }
    let rule = rule(it.next()?)?;
    let key = it.next()?;
    let field = it.next();
    if it.next().is_some() || !valid_key(key) || field.is_some_and(|f| !valid_key(f)) {
        return None;
    }
    if rule.key_is_int && key.parse::<i64>().is_err() {
        return None;
    }
    Some(AdoptedRef { rule, key, field })
}

/// The ref of a row's sealed value (`field = None`) or of one field of it.
pub fn adopted_ref(table: &str, key: &str, field: Option<&str>) -> SecretRef {
    match field {
        Some(f) => SecretRef::new(format!("adopted/{table}/{key}/{f}")),
        None => SecretRef::new(format!("adopted/{table}/{key}")),
    }
}

fn bind_key<'q>(
    q: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>>,
    rule: &Rule,
    key: &str,
) -> sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>> {
    if rule.key_is_int {
        q.bind(key.parse::<i64>().unwrap_or(-1))
    } else {
        q.bind(key.to_string())
    }
}

/// Which fields of the sealed value `ctx` may use, and whether they are public. `Err` is already audited.
enum Access {
    Whole,
    Public,
    Secret,
}

async fn access(ctx: &Ctx, a: &AdoptedRef<'_>) -> Result<Access> {
    let table = a.rule.table;
    if !ctx.manifest().adopt.iter().any(|t| t == table) {
        return Err(ctx.deny(format!("adopt:{table}")));
    }
    let k = ctx.kernel()?;
    match &a.rule.owner {
        Owner::ByKind {
            column,
            prefix,
            kinds,
        } => {
            let sql = format!("SELECT {column} FROM {table} WHERE {} = ?", a.rule.key);
            let kind: Option<String> = bind_key(sqlx::query(&sql), a.rule, a.key)
                .fetch_optional(&k.pool)
                .await?
                .map(|row| row.get::<String, _>(0));
            let Some(kind) = kind else {
                return Err(KernelError::Unavailable(format!("no {table} row {}", a.key)).into());
            };
            if format!("{prefix}{kind}") != ctx.id() {
                return Err(ctx.deny(format!("adopt:{table}:{kind}")));
            }
            let Some(spec) = kinds.iter().find(|s| s.kind == kind) else {
                return Err(ctx.deny(format!("adopt:{table}:{kind}")));
            };
            match a.field {
                Some(f) if spec.public.contains(&f) => Ok(Access::Public),
                Some(f) if spec.secret.contains(&f) => Ok(Access::Secret),
                _ => Err(ctx.deny(format!("adopt:{table}:{kind}:field"))),
            }
        }
        Owner::Plugin { id, keys } => {
            if *id != ctx.id() || keys.is_some_and(|ks| !ks.contains(&a.key)) || a.field.is_some() {
                return Err(ctx.deny(format!("adopt:{table}")));
            }
            Ok(Access::Whole)
        }
    }
}

/// Checks that `ctx` owns the row behind an `adopted/…` ref. Returns the audit label of the use.
pub(crate) async fn authorize(ctx: &Ctx, r: &SecretRef) -> Result<String> {
    let Some(a) = parse_ref(r) else {
        return Err(ctx.deny("secrets:adopted"));
    };
    access(ctx, &a).await?;
    Ok(format!("adopt:{}", a.rule.table))
}

/// Is `r` a public field of a row `ctx` owns? (Then its value is owner-configured data the plugin may read, such
/// as an SMTP host.)
pub(crate) async fn is_public_field(ctx: &Ctx, r: &SecretRef) -> Result<bool> {
    let Some(a) = parse_ref(r) else {
        return Err(ctx.deny("secrets:adopted"));
    };
    Ok(matches!(access(ctx, &a).await?, Access::Public))
}

/// One adopted row: the plain columns, and a fingerprint of the sealed value (it changes when the sealed
/// value does; it reveals nothing about it).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AdoptedRow {
    pub key: String,
    pub columns: Map<String, Value>,
    pub fingerprint: String,
}

/// A plugin's read-only view of its rows of one adopted table.
#[derive(Clone)]
pub struct Adopted {
    ctx: Ctx,
    rule: &'static Rule,
}

impl std::fmt::Debug for Adopted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Adopted({} for {})", self.rule.table, self.ctx.id())
    }
}

impl Adopted {
    pub(crate) fn open(ctx: &Ctx, table: &str) -> Result<Adopted> {
        match rule(table) {
            Some(rule) if ctx.manifest().adopt.iter().any(|t| t == table) => Ok(Adopted {
                ctx: ctx.clone(),
                rule,
            }),
            _ => Err(ctx.deny(format!("adopt:{table}"))),
        }
    }

    pub fn table(&self) -> &'static str {
        self.rule.table
    }

    /// The plugin's rows, ordered by key. Other owners' rows are filtered out by the kernel.
    pub async fn rows(&self) -> Result<Vec<AdoptedRow>> {
        let k = self.ctx.kernel()?;
        let r = self.rule;
        let cols = r.columns.join(", ");
        let (filter, binds): (String, Vec<String>) = match &r.owner {
            Owner::ByKind { column, prefix, .. } => {
                let kind = self.ctx.id().strip_prefix(prefix).unwrap_or("");
                (format!("WHERE {column} = ?"), vec![kind.to_string()])
            }
            Owner::Plugin { keys: Some(ks), .. } => (
                format!(
                    "WHERE {} IN ({})",
                    r.key,
                    ks.iter().map(|_| "?").collect::<Vec<_>>().join(", ")
                ),
                ks.iter().map(|s| s.to_string()).collect(),
            ),
            Owner::Plugin { keys: None, .. } => (String::new(), Vec::new()),
        };
        let sql = format!(
            "SELECT {cols}, {key} AS __key, {sealed} AS __sealed FROM {table} {filter} ORDER BY {key}",
            key = r.key,
            sealed = r.sealed,
            table = r.table,
        );
        let mut q = sqlx::query(&sql);
        for b in &binds {
            q = q.bind(b.clone());
        }
        let rows = q.fetch_all(&k.pool).await?;
        self.ctx.allow(&format!("adopt:{}", r.table));
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let mut columns = Map::new();
            for (i, c) in r.columns.iter().enumerate() {
                let v = if let Ok(n) = row.try_get::<i64, _>(i) {
                    Value::from(n)
                } else if let Ok(s) = row.try_get::<String, _>(i) {
                    Value::from(s)
                } else {
                    Value::Null
                };
                columns.insert((*c).to_string(), v);
            }
            let key: String = match row.try_get::<i64, _>("__key") {
                Ok(n) => n.to_string(),
                Err(_) => row.try_get::<String, _>("__key").unwrap_or_default(),
            };
            let sealed: String = row.try_get("__sealed").unwrap_or_default();
            let mut h = Sha256::new();
            h.update(r.table.as_bytes());
            h.update([0]);
            h.update(sealed.as_bytes());
            out.push(AdoptedRow {
                key,
                columns,
                fingerprint: hex::encode(&h.finalize()[..12]),
            });
        }
        Ok(out)
    }

    /// The ref of a row's sealed value (`field = None`) or of one field of it. Using it is checked then.
    pub fn secret(&self, key: &str, field: Option<&str>) -> SecretRef {
        adopted_ref(self.rule.table, key, field)
    }

    /// A public field of a row's sealed value, in plain text (a Telegram chat id, an email address). Secret
    /// fields are refused (and audited).
    pub async fn public_field(&self, key: &str, field: &str) -> Result<String> {
        let r = self.secret(key, Some(field));
        let Some(a) = parse_ref(&r) else {
            return Err(self.ctx.deny(format!("adopt:{}", self.rule.table)));
        };
        if !matches!(access(&self.ctx, &a).await?, Access::Public) {
            return Err(self
                .ctx
                .deny(format!("adopt:{}:secret-field", self.rule.table)));
        }
        let k = self.ctx.kernel()?;
        let b = k.secrets.load(&r).await?;
        String::from_utf8(b.expose().to_vec())
            .map_err(|_| KernelError::Unavailable("the field is not text".into()).into())
    }

    /// Every public field of a row.
    pub async fn public_fields(&self, key: &str) -> Result<Map<String, Value>> {
        let mut out = Map::new();
        let Owner::ByKind { prefix, kinds, .. } = &self.rule.owner else {
            return Ok(out);
        };
        let kind = self.ctx.id().strip_prefix(prefix).unwrap_or("");
        let Some(spec) = kinds.iter().find(|s| s.kind == kind) else {
            return Ok(out);
        };
        for f in spec.public {
            out.insert(
                (*f).to_string(),
                Value::from(self.public_field(key, f).await?),
            );
        }
        Ok(out)
    }

    /// The names of the public and secret fields of this plugin's rows.
    pub fn fields(&self) -> (Vec<&'static str>, Vec<&'static str>) {
        match &self.rule.owner {
            Owner::ByKind { prefix, kinds, .. } => {
                let kind = self.ctx.id().strip_prefix(prefix).unwrap_or("");
                kinds
                    .iter()
                    .find(|s| s.kind == kind)
                    .map(|s| (s.public.to_vec(), s.secret.to_vec()))
                    .unwrap_or_default()
            }
            Owner::Plugin { .. } => (Vec::new(), Vec::new()),
        }
    }
}

/// The app's sealer, as the kernel needs it to open (and, for the few kernel-created secrets such as the Web
/// Push key, seal) adopted values.
pub trait SealOps: Send + Sync + 'static {
    fn open(&self, context: &str, sealed: &str) -> anyhow::Result<Vec<u8>>;
    fn seal(&self, context: &str, plain: &[u8]) -> anyhow::Result<String>;
}

/// A secret backend for `adopted/…` refs, in front of the app's other backend. The app builds it once:
/// `SealedRows::new(pool, Arc::new(MySealer), Arc::new(ExistingBackend))`.
pub struct SealedRows {
    pool: SqlitePool,
    ops: Arc<dyn SealOps>,
    fallback: Arc<dyn SecretBackend>,
}

impl SealedRows {
    pub fn new(
        pool: SqlitePool,
        ops: Arc<dyn SealOps>,
        fallback: Arc<dyn SecretBackend>,
    ) -> SealedRows {
        SealedRows {
            pool,
            ops,
            fallback,
        }
    }
}

fn field_of(plain: &[u8], field: &str) -> Result<SecretBytes> {
    let v: Value = serde_json::from_slice(plain)
        .map_err(|_| KernelError::Unavailable("the sealed value is not a JSON object".into()))?;
    match v.get(field) {
        Some(Value::String(s)) => Ok(SecretBytes::new(s.clone().into_bytes())),
        Some(Value::Number(n)) => Ok(SecretBytes::new(n.to_string().into_bytes())),
        _ => Err(KernelError::Unavailable(format!("the sealed value has no `{field}`")).into()),
    }
}

#[async_trait]
impl SecretBackend for SealedRows {
    async fn load(&self, r: &SecretRef) -> Result<SecretBytes> {
        if r.scope() != "adopted" {
            return self.fallback.load(r).await;
        }
        let a = parse_ref(r).ok_or_else(|| KernelError::Unavailable(format!("bad ref {r}")))?;
        let sql = format!(
            "SELECT {} FROM {} WHERE {} = ?",
            a.rule.sealed, a.rule.table, a.rule.key
        );
        let sealed: Option<String> = bind_key(sqlx::query(&sql), a.rule, a.key)
            .fetch_optional(&self.pool)
            .await?
            .map(|row| row.get::<String, _>(0));
        let sealed = sealed.ok_or_else(|| KernelError::Unavailable(format!("no secret {r}")))?;
        let plain = SecretBytes::new(
            self.ops
                .open(&(a.rule.context)(a.key), &sealed)
                .map_err(|_| KernelError::Unavailable(format!("cannot open {r}")))?,
        );
        match a.field {
            Some(f) => field_of(plain.expose(), f),
            None => Ok(plain),
        }
    }

    async fn store(&self, r: &SecretRef, secret: SecretBytes) -> Result<()> {
        if r.scope() != "adopted" {
            return self.fallback.store(r, secret).await;
        }
        let a = parse_ref(r).ok_or_else(|| KernelError::Unavailable(format!("bad ref {r}")))?;
        // Only whole values of single-owner keyed rows (the Web Push key) are created by the kernel.
        if !matches!(a.rule.owner, Owner::Plugin { keys: Some(_), .. }) || a.field.is_some() {
            return Err(KernelError::Unavailable(format!("{r} cannot be stored")).into());
        }
        let sealed = self
            .ops
            .seal(&(a.rule.context)(a.key), secret.expose())
            .map_err(|_| KernelError::Unavailable("sealing failed".into()))?;
        // Two first uses at once: keep whichever was stored first.
        let sql = format!(
            "INSERT OR IGNORE INTO {} ({}, {}) VALUES (?, ?)",
            a.rule.table, a.rule.key, a.rule.sealed
        );
        sqlx::query(&sql)
            .bind(a.key.to_string())
            .bind(sealed)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn sign_eip712(&self, r: &SecretRef, typed_data: &Value) -> Result<Vec<u8>> {
        self.fallback.sign_eip712(r, typed_data).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims() {
        assert!(check_claim("notify.telegram", "channels").is_ok());
        assert!(check_claim("notify.email", "channels").is_ok());
        assert!(check_claim("notify.sms", "channels").is_err());
        assert!(check_claim("acme.telegram", "channels").is_err());
        assert!(check_claim("notify.webpush", "push_subscriptions").is_ok());
        assert!(check_claim("notify.telegram", "push_subscriptions").is_err());
        assert!(check_claim("notify.telegram", "accounts").is_err());
        let a = vec!["channels".to_string(), "health_days".to_string()];
        assert_eq!(sql_tables(&a), vec!["health_days".to_string()]);
        assert_eq!(
            owner_claims("notify.telegram", &a),
            vec![
                "channels{kind=telegram}".to_string(),
                "health_days".to_string()
            ]
        );
        let w = vec!["push_subscriptions".to_string(), "settings".to_string()];
        assert_eq!(
            owner_claims("notify.webpush", &w),
            vec![
                "push_subscriptions".to_string(),
                "settings{key=vapid}".to_string()
            ]
        );
    }

    #[test]
    fn refs() {
        let r = adopted_ref("channels", "3", Some("bot_token"));
        let a = parse_ref(&r).unwrap();
        assert_eq!(
            (a.rule.table, a.key, a.field),
            ("channels", "3", Some("bot_token"))
        );
        for bad in [
            "adopted/channels/x/bot_token",
            "adopted/accounts/1",
            "adopted/channels/1/a/b",
            "adopted/channels/1/../x",
            "adopted/channels",
            "exchange/1/secret",
        ] {
            assert!(parse_ref(&SecretRef::new(bad)).is_none(), "{bad}");
        }
        assert!(parse_ref(&SecretRef::new("adopted/settings/vapid")).is_some());
    }
}
