//! What every `notify.*` built-in plugin shares.
//!
//! A channel kind implements [`Kind`]: its manifest, its adopted table and how one message goes out. Wrapped in
//! [`ChannelPlugin`], it gets:
//!
//! - one [`NotifyChannel`] service per enabled row of its adopted table, named `<plugin id>:<row id>`
//!   (`notify.telegram:3`), rebuilt when the rows change (`adopted.changed@1` from the app, and a 30 s check
//!   as a fallback). Each service lives on its own child scope, so disabling the plugin removes them all at once
//!   and the kernel's [`kernel::Notifier`] stops reaching them on the next send;
//! - routes under `/api/p/<id>/rpc/`: `schema`, `channels` (rows, without secrets, with delivery status) and
//!   `test` (a stored channel by id, or an unsaved config whose secrets are handed straight to the kernel);
//! - its own state: `p_<id>__status`, the last delivery result per channel (error text is already scrubbed of
//!   secrets by the kernel);
//! - a JSON-schema config: `min_level` and `include_title` for every kind, plus the kind's own fields.
//!
//! The plugin never holds a channel secret: it builds an [`EgressRequest`] (or [`SmtpRequest`]) with a
//! [`SecretRef`] and the kernel attaches the value.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Serialize;
use serde_json::{json, Map, Value};

pub use sealpilot_kernel as kernel;
pub use sealpilot_notify as notify;

use kernel::{
    Adopted, AdoptedChanged, AdoptedRow, BoxFuture, Ctx, EgressRequest, HeldSecret, Manifest,
    Migration, Notification, NotifyChannel, NotifyLevel, Plugin, Result, SecretRef, Sourced,
};

/// How often rows are re-read when no `adopted.changed@1` arrives.
pub const REFRESH_EVERY: Duration = Duration::from_secs(30);

/// The title and text of the test message (as the app's Channels page sent them).
pub const TEST_TITLE: &str = "SealPilot";
pub const TEST_TEXT: &str = "Test message: this channel works.";

fn rank(l: NotifyLevel) -> u8 {
    match l {
        NotifyLevel::Info => 0,
        NotifyLevel::Warn => 1,
        NotifyLevel::Alert => 2,
    }
}

/// A channel plugin's configuration. Defaults reproduce the app's messages exactly.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Config {
    /// Notifications below this level are skipped (and count as delivered).
    pub min_level: NotifyLevel,
    /// Put the title above the text (chat kinds) or use it as the subject (email). Off: the text alone.
    pub include_title: bool,
    /// How often rows are re-read when no `adopted.changed@1` arrives, seconds.
    pub refresh_secs: u64,
    /// The kind's own settings, checked against [`Kind::extra_schema`].
    pub extra: Map<String, Value>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            min_level: NotifyLevel::Info,
            include_title: true,
            refresh_secs: REFRESH_EVERY.as_secs(),
            extra: Map::new(),
        }
    }
}

impl Config {
    /// Parses and validates a plugin config against the common fields and the kind's `extra` properties.
    pub fn parse(v: &Value, extra_props: &Value) -> Result<Config> {
        let mut c = Config::default();
        let obj = match v {
            Value::Null => return Ok(c),
            Value::Object(o) => o,
            _ => anyhow::bail!("config must be an object"),
        };
        let extra_props = extra_props.as_object().cloned().unwrap_or_default();
        for (k, val) in obj {
            match k.as_str() {
                "min_level" => {
                    c.min_level = serde_json::from_value(val.clone())
                        .map_err(|_| anyhow::anyhow!("min_level must be info, warn or alert"))?
                }
                "include_title" => {
                    c.include_title = val
                        .as_bool()
                        .ok_or_else(|| anyhow::anyhow!("include_title must be true or false"))?
                }
                "refresh_secs" => {
                    c.refresh_secs = val
                        .as_u64()
                        .filter(|n| (1..=3600).contains(n))
                        .ok_or_else(|| anyhow::anyhow!("refresh_secs must be 1 to 3600"))?
                }
                other => {
                    let Some(spec) = extra_props.get(other) else {
                        anyhow::bail!("unknown setting `{other}`");
                    };
                    let ty = spec.get("type").and_then(Value::as_str).unwrap_or("");
                    let ok = match ty {
                        "boolean" => val.is_boolean(),
                        "string" => val.is_string(),
                        "integer" => val.is_i64(),
                        _ => true,
                    };
                    anyhow::ensure!(ok, "`{other}` must be a {ty}");
                    c.extra.insert(other.to_string(), val.clone());
                }
            }
        }
        Ok(c)
    }

    /// A boolean kind setting (false when unset).
    pub fn flag(&self, name: &str) -> bool {
        self.extra
            .get(name)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
}

/// The JSON schema of a channel plugin's config: the common fields plus the kind's own.
pub fn schema(title: &str, extra_props: &Value) -> Value {
    let mut props = json!({
        "min_level": {
            "type": "string", "enum": ["info", "warn", "alert"], "default": "info",
            "title": "Lowest level to deliver",
        },
        "include_title": {
            "type": "boolean", "default": true,
            "title": "Show the title above the text (or as the email subject)",
        },
        "refresh_secs": {
            "type": "integer", "minimum": 1, "maximum": 3600, "default": 30,
            "title": "Re-read the channels this often (seconds) when no change event arrives",
        },
    });
    if let (Some(p), Some(e)) = (props.as_object_mut(), extra_props.as_object()) {
        for (k, v) in e {
            p.insert(k.clone(), v.clone());
        }
    }
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": title,
        "type": "object",
        "additionalProperties": false,
        "properties": props,
    })
}

/// Where a channel's settings come from: a stored (sealed) row, or a config typed into the setup form and not
/// saved yet. Either way, secret fields are only ever [`SecretRef`]s.
pub enum Fields {
    Stored {
        adopted: Adopted,
        id: String,
        public: Map<String, Value>,
    },
    Unsaved {
        public: HashMap<String, String>,
        held: HashMap<String, HeldSecret>,
    },
}

impl Fields {
    /// A public field (a chat id, an address).
    pub fn public(&self, name: &str) -> Result<String> {
        match self {
            Fields::Stored { public, .. } => public
                .get(name)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| anyhow::anyhow!("the channel has no `{name}`")),
            Fields::Unsaved { public, .. } => public
                .get(name)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("`{name}` is required")),
        }
    }

    /// The ref of a secret field; the kernel attaches its value.
    pub fn secret(&self, name: &str) -> Result<SecretRef> {
        match self {
            Fields::Stored { adopted, id, .. } => Ok(adopted.secret(id, Some(name))),
            Fields::Unsaved { held, .. } => held
                .get(name)
                .map(HeldSecret::secret_ref)
                .ok_or_else(|| anyhow::anyhow!("`{name}` is required")),
        }
    }

    /// A public field as an SMTP address source: for a stored row, the kernel reads it from the row itself, so
    /// the host is the owner's choice and not the plugin's.
    pub fn sourced(&self, name: &str) -> Result<Sourced> {
        match self {
            Fields::Stored { adopted, id, .. } => Ok(Sourced::Ref(adopted.secret(id, Some(name)))),
            Fields::Unsaved { .. } => Ok(Sourced::Plain(self.public(name)?)),
        }
    }
}

/// One message to send.
pub struct SendArgs<'a> {
    pub ctx: &'a Ctx,
    pub fields: &'a Fields,
    pub config: &'a Config,
    /// Empty when `include_title` is off.
    pub title: &'a str,
    pub text: &'a str,
    /// The row key, for a stored channel.
    pub id: Option<&'a str>,
}

/// A channel kind.
pub trait Kind: Send + Sync + Sized + 'static {
    fn manifest(&self) -> &'static Manifest;

    /// The adopted table holding this kind's channels.
    fn table(&self) -> &'static str {
        "channels"
    }

    /// JSON-schema `properties` of the kind's own settings.
    fn extra_schema(&self) -> Value {
        json!({})
    }

    /// Does this row get a service? By default: rows with `enabled` on.
    fn wanted(&self, row: &AdoptedRow) -> bool {
        row.columns
            .get("enabled")
            .and_then(Value::as_i64)
            .unwrap_or(1)
            != 0
    }

    /// Row keys to leave out (Web Push: devices that unsubscribed).
    fn skip<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<HashSet<String>>> {
        let _ = ctx;
        Box::pin(async { Ok(HashSet::new()) })
    }

    /// More migrations of the plugin's own tables, after `status` (version 1).
    fn migrations(&self, prefix: &str) -> Vec<Migration> {
        let _ = prefix;
        Vec::new()
    }

    /// Sends one message.
    fn send<'a>(&'a self, a: SendArgs<'a>) -> BoxFuture<'a, Result<()>>;

    /// More routes under `/rpc/` (Telegram's `lookup`, Web Push's `key`).
    fn routes(&self, state: Arc<State<Self>>) -> Router {
        let _ = state;
        Router::new()
    }
}

/// Sends an HTTP request and reads the answer the way the app always did.
pub async fn post_checked(ctx: &Ctx, kind: &str, req: EgressRequest) -> Result<()> {
    let r = ctx.http().send(req).await?;
    notify::check_response(kind, r.status, &r.text()).map_err(anyhow::Error::from)
}

/// The service name of a row: `<plugin id>:<row key>`.
pub fn service_name(plugin: &str, key: &str) -> String {
    format!("{plugin}:{key}")
}

struct Live {
    fingerprint: String,
    scope: Ctx,
}

/// A running channel plugin.
pub struct State<K: Kind> {
    pub kind: Arc<K>,
    pub ctx: Ctx,
    pub config: Config,
    pub adopted: Adopted,
    live: Mutex<HashMap<String, Live>>,
    refreshing: tokio::sync::Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl<K: Kind> State<K> {
    /// Brings the services in line with the rows: removes those of rows gone, disabled or changed, adds the
    /// new ones. Returns the number of live services.
    pub async fn refresh(self: &Arc<Self>) -> Result<usize> {
        let _g = self.refreshing.lock().await;
        let rows = self.adopted.rows().await?;
        let skip = self.kind.skip(&self.ctx).await?;
        let want: HashMap<String, AdoptedRow> = rows
            .into_iter()
            .filter(|r| self.kind.wanted(r) && !skip.contains(&r.key))
            .map(|r| (r.key.clone(), r))
            .collect();
        let stale: Vec<Live> = {
            let mut live = lock(&self.live);
            let keys: Vec<String> = live
                .iter()
                .filter(|(k, l)| want.get(*k).is_none_or(|r| r.fingerprint != l.fingerprint))
                .map(|(k, _)| k.clone())
                .collect();
            keys.iter().filter_map(|k| live.remove(k)).collect()
        };
        for l in stale {
            l.scope.dispose();
        }
        let missing: Vec<AdoptedRow> = {
            let live = lock(&self.live);
            want.into_values()
                .filter(|r| !live.contains_key(&r.key))
                .collect()
        };
        for row in missing {
            let public = match self.adopted.public_fields(&row.key).await {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!(plugin = %self.ctx.id(), channel = %row.key, error = %e, "channel skipped");
                    continue;
                }
            };
            let scope = self.ctx.child()?;
            let svc: Arc<dyn NotifyChannel> = Arc::new(ChannelService {
                state: self.clone(),
                id: row.key.clone(),
                fields: Fields::Stored {
                    adopted: self.adopted.clone(),
                    id: row.key.clone(),
                    public,
                },
            });
            if let Err(e) =
                scope.provide::<dyn NotifyChannel>(&service_name(self.ctx.id(), &row.key), svc)
            {
                scope.dispose();
                return Err(e);
            }
            lock(&self.live).insert(
                row.key.clone(),
                Live {
                    fingerprint: row.fingerprint.clone(),
                    scope,
                },
            );
        }
        Ok(lock(&self.live).len())
    }

    /// Sends through the kind and records the outcome in `status`.
    pub async fn deliver(&self, fields: &Fields, id: Option<&str>, n: &Notification) -> Result<()> {
        if rank(n.level) < rank(self.config.min_level) {
            return Ok(());
        }
        let title = if self.config.include_title {
            n.title.as_str()
        } else {
            ""
        };
        let r = self
            .kind
            .send(SendArgs {
                ctx: &self.ctx,
                fields,
                config: &self.config,
                title,
                text: &n.body,
                id,
            })
            .await;
        if let Some(id) = id {
            self.record(id, r.as_ref().err().map(|e| format!("{e:#}")))
                .await;
        }
        r
    }

    async fn record(&self, id: &str, error: Option<String>) {
        let db = self.ctx.db();
        let p = db.prefix().to_string();
        let now = now_ms();
        let r = match error {
            None => {
                db.execute(
                    &format!("INSERT INTO {p}status (channel_id, last_ok_at) VALUES (?, ?) ON CONFLICT(channel_id) DO UPDATE SET last_ok_at = excluded.last_ok_at"),
                    &[key_json(id), json!(now)],
                )
                .await
            }
            Some(e) => {
                let e: String = e.chars().take(300).collect();
                db.execute(
                    &format!("INSERT INTO {p}status (channel_id, last_error_at, last_error) VALUES (?, ?, ?) ON CONFLICT(channel_id) DO UPDATE SET last_error_at = excluded.last_error_at, last_error = excluded.last_error"),
                    &[key_json(id), json!(now), json!(e)],
                )
                .await
            }
        };
        if let Err(e) = r {
            tracing::warn!(plugin = %self.ctx.id(), error = %e, "status not saved");
        }
    }

    /// Fields for a test with an unsaved config: public fields as given, secret ones handed to the kernel.
    pub fn unsaved(&self, cfg: &Map<String, Value>) -> Result<Fields> {
        let (public_names, secret_names) = self.adopted.fields();
        let text = |k: &str| -> Result<String> {
            match cfg.get(k) {
                Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.clone()),
                Some(Value::Number(n)) => Ok(n.to_string()),
                _ => anyhow::bail!("`{k}` is required"),
            }
        };
        let mut public = HashMap::new();
        for k in public_names {
            public.insert(k.to_string(), text(k)?);
        }
        let mut held = HashMap::new();
        for k in secret_names {
            held.insert(k.to_string(), self.ctx.vault().hold(text(k)?.into_bytes()));
        }
        Ok(Fields::Unsaved { public, held })
    }

    /// The stored fields of one of this plugin's rows (enabled or not).
    pub async fn stored(&self, id: &str) -> Result<Option<Fields>> {
        if !self.adopted.rows().await?.iter().any(|r| r.key == id) {
            return Ok(None);
        }
        Ok(Some(Fields::Stored {
            adopted: self.adopted.clone(),
            id: id.to_string(),
            public: self.adopted.public_fields(id).await?,
        }))
    }

    /// The live service names, for tests and the status page.
    pub fn live(&self) -> Vec<String> {
        let mut v: Vec<String> = lock(&self.live).keys().cloned().collect();
        v.sort();
        v
    }
}

/// A row key as stored in the plugin's tables (integer keys as integers, which keeps the tables free of
/// implicit `sqlite_autoindex_*` indexes the authorizer would refuse).
pub fn key_json(key: &str) -> Value {
    key.parse::<i64>()
        .map(Value::from)
        .unwrap_or_else(|_| Value::from(key))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

struct ChannelService<K: Kind> {
    state: Arc<State<K>>,
    id: String,
    fields: Fields,
}

#[async_trait]
impl<K: Kind> NotifyChannel for ChannelService<K> {
    async fn send(&self, n: &Notification) -> Result<()> {
        self.state.deliver(&self.fields, Some(&self.id), n).await
    }
}

/// An rpc error answer.
pub fn rpc_error(status: StatusCode, e: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    (status, Json(json!({"error": e.to_string()})))
}

fn routes<K: Kind>(st: Arc<State<K>>) -> Router {
    let schema_v = schema(st.ctx.manifest().name.get("en"), &st.kind.extra_schema());
    let s1 = st.clone();
    let s2 = st.clone();
    let base = Router::new()
        .route(
            "/rpc/schema",
            get(move || {
                let v = schema_v.clone();
                async move { Json(v) }
            }),
        )
        .route(
            "/rpc/channels",
            get(move || {
                let st = s1.clone();
                async move {
                    let rows = match st.adopted.rows().await {
                        Ok(r) => r,
                        Err(e) => return rpc_error(StatusCode::INTERNAL_SERVER_ERROR, e),
                    };
                    let p = st.ctx.db().prefix().to_string();
                    let status = st
                        .ctx
                        .db()
                        .fetch_all(
                            &format!("SELECT channel_id, last_ok_at, last_error_at, last_error FROM {p}status"),
                            &[],
                        )
                        .await
                        .unwrap_or_default();
                    let live = st.live();
                    let out: Vec<Value> = rows
                        .into_iter()
                        .map(|r| {
                            let s = status
                                .iter()
                                .find(|s| s.get("channel_id").and_then(Value::as_i64).map(|n| n.to_string()).as_deref() == Some(r.key.as_str()))
                                .cloned();
                            let mut o = r.columns.clone();
                            o.insert("live".into(), json!(live.contains(&r.key)));
                            o.insert("status".into(), json!(s));
                            Value::Object(o)
                        })
                        .collect();
                    (StatusCode::OK, Json(json!(out)))
                }
            }),
        )
        .route(
            "/rpc/test",
            post(move |Json(b): Json<Value>| {
                let st = s2.clone();
                async move { test(&st, &b).await }
            }),
        );
    base.merge(st.kind.routes(st.clone()))
}

/// `POST rpc/test`: `{"id": "3"}` for a stored channel (enabled or not), or `{"config": {...}}` for one not
/// saved yet. Optional `title` and `text` (the Channels page sends its own welcome text when adding).
async fn test<K: Kind>(st: &Arc<State<K>>, b: &Value) -> (StatusCode, Json<Value>) {
    let title = b.get("title").and_then(Value::as_str).unwrap_or(TEST_TITLE);
    let text = b.get("text").and_then(Value::as_str).unwrap_or(TEST_TEXT);
    let id = b.get("id").map(|v| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    });
    let fields = match (id.as_deref(), b.get("config").and_then(Value::as_object)) {
        (Some(id), _) => match st.stored(id).await {
            Ok(Some(f)) => f,
            Ok(None) => return rpc_error(StatusCode::NOT_FOUND, "no such channel"),
            Err(e) => return rpc_error(StatusCode::INTERNAL_SERVER_ERROR, e),
        },
        (None, Some(cfg)) => match st.unsaved(cfg) {
            Ok(f) => f,
            Err(e) => return rpc_error(StatusCode::BAD_REQUEST, e),
        },
        (None, None) => return rpc_error(StatusCode::BAD_REQUEST, "give an id or a config"),
    };
    let n = Notification {
        title: title.to_string(),
        body: text.to_string(),
        level: NotifyLevel::Alert,
        url: None,
        plugin: String::new(),
    };
    match st.deliver(&fields, id.as_deref(), &n).await {
        Ok(()) => (StatusCode::OK, Json(json!({"ok": true}))),
        Err(e) => rpc_error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

/// A channel kind as a kernel plugin.
pub struct ChannelPlugin<K: Kind>(pub Arc<K>);

impl<K: Kind> ChannelPlugin<K> {
    pub fn boxed(kind: K) -> Box<dyn Plugin> {
        Box::new(ChannelPlugin(Arc::new(kind)))
    }
}

fn status_migration(prefix: &str) -> Migration {
    Migration::new(
        1,
        "status",
        format!(
            "CREATE TABLE {prefix}status (\n    channel_id    INTEGER PRIMARY KEY,\n    last_ok_at    INTEGER,\n    last_error_at INTEGER,\n    last_error    TEXT\n);"
        ),
    )
}

impl<K: Kind> Plugin for ChannelPlugin<K> {
    fn manifest(&self) -> &'static Manifest {
        self.0.manifest()
    }

    fn apply<'a>(&'a self, ctx: Ctx, config: Value) -> BoxFuture<'a, Result<()>> {
        let kind = self.0.clone();
        Box::pin(async move {
            let config = Config::parse(&config, &kind.extra_schema())?;
            let db = ctx.db();
            let mut migrations = vec![status_migration(db.prefix())];
            migrations.extend(kind.migrations(db.prefix()));
            db.migrate(&migrations).await?;
            let adopted = ctx.adopted(kind.table())?;
            let st = Arc::new(State {
                kind,
                ctx: ctx.clone(),
                config,
                adopted,
                live: Mutex::new(HashMap::new()),
                refreshing: tokio::sync::Mutex::new(()),
            });
            st.refresh().await?;
            let s = st.clone();
            ctx.on::<AdoptedChanged>(move |_, ev| {
                let s = s.clone();
                Box::pin(async move {
                    if ev.table == s.adopted.table() {
                        if let Err(e) = s.refresh().await {
                            tracing::warn!(plugin = %s.ctx.id(), error = %e, "channel refresh failed");
                        }
                    }
                })
            })?;
            let s = st.clone();
            ctx.every(Duration::from_secs(st.config.refresh_secs), move |_| {
                let s = s.clone();
                Box::pin(async move {
                    if let Err(e) = s.refresh().await {
                        tracing::warn!(plugin = %s.ctx.id(), error = %e, "channel refresh failed");
                    }
                })
            });
            ctx.route(routes(st))?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_parsing() {
        let extra = json!({"silent": {"type": "boolean", "default": false}});
        assert_eq!(
            Config::parse(&json!({}), &extra).unwrap(),
            Config::default()
        );
        let c = Config::parse(&json!({"min_level": "warn", "silent": true}), &extra).unwrap();
        assert_eq!(c.min_level, NotifyLevel::Warn);
        assert!(c.flag("silent"));
        assert!(Config::parse(&json!({"colour": 1}), &extra).is_err());
        assert!(Config::parse(&json!({"silent": "yes"}), &extra).is_err());
        assert!(Config::parse(&json!({"min_level": "loud"}), &extra).is_err());
        let s = schema("x", &extra);
        assert_eq!(s["additionalProperties"], json!(false));
        assert!(s["properties"]["silent"].is_object());
        assert!(s["properties"]["min_level"].is_object());
    }
}
