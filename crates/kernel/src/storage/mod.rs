//! Storage: the kernel's own tables, plugin namespaces (`p_<id>__*`) with their own migrations, and KV.

mod authorizer;
mod guard;

use std::collections::HashMap;
use std::path::Path;

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::pool::PoolConnection;
use sqlx::sqlite::{SqliteArguments, SqlitePoolOptions, SqliteRow};
use sqlx::Sqlite;
use sqlx::{Column, Row, SqlitePool, TypeInfo, ValueRef};

pub use guard::{check_sql, check_sql_in, Namespace, SqlMode};

use crate::ctx::Ctx;
use crate::error::{KernelError, Result};
use authorizer::{Policy, PolicyGuard};

/// The kernel's own migrations, tracked in `kernel_schema_migrations` so they never meet the app's
/// `_sqlx_migrations`.
const KERNEL_MIGRATIONS: &[(i64, &str, &str)] = &[
    (
        1,
        "kernel_init",
        include_str!("../../migrations/0001_kernel_init.sql"),
    ),
    (
        2,
        "table_owner",
        include_str!("../../migrations/0002_table_owner.sql"),
    ),
];

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn checksum(sql: &str) -> String {
    hex::encode(Sha256::digest(sql.as_bytes()))
}

pub(crate) async fn migrate_kernel(pool: &SqlitePool) -> Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS kernel_schema_migrations (
            version INTEGER PRIMARY KEY, name TEXT NOT NULL, checksum TEXT NOT NULL, applied_at INTEGER NOT NULL)",
    )
    .execute(pool)
    .await?;
    let applied: HashMap<i64, String> = sqlx::query_as::<_, (i64, String)>(
        "SELECT version, checksum FROM kernel_schema_migrations",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();
    for (version, name, sql) in KERNEL_MIGRATIONS {
        let sum = checksum(sql);
        if let Some(have) = applied.get(version) {
            if *have != sum {
                anyhow::bail!("kernel migration {version} ({name}) changed after it was applied");
            }
            continue;
        }
        let mut tx = pool.begin().await?;
        sqlx::raw_sql(sql).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO kernel_schema_migrations (version, name, checksum, applied_at) VALUES (?, ?, ?, ?)")
            .bind(version)
            .bind(name)
            .bind(&sum)
            .bind(now_ms())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        tracing::info!(version, name, "kernel migration applied");
    }
    Ok(())
}

/// A pool on the same database for plugin SQL, each connection guarded by the authorizer.
pub(crate) async fn plugin_pool(main: &SqlitePool) -> Result<SqlitePool> {
    let opts = (*main.connect_options()).clone();
    let pool = SqlitePoolOptions::new()
        .max_connections(2)
        .min_connections(0)
        .after_connect(|conn, _| Box::pin(async move { authorizer::install(conn).await }))
        .connect_with(opts)
        .await?;
    Ok(pool)
}

pub(crate) async fn load_plugin_states(
    pool: &SqlitePool,
) -> Result<HashMap<String, (bool, Value)>> {
    let rows: Vec<(String, bool, String)> =
        sqlx::query_as("SELECT plugin, enabled, config FROM kernel_plugin_state")
            .fetch_all(pool)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(p, e, c)| {
            (
                p,
                (
                    e,
                    serde_json::from_str(&c).unwrap_or(Value::Object(Map::new())),
                ),
            )
        })
        .collect())
}

pub(crate) async fn save_plugin_state(
    pool: &SqlitePool,
    id: &str,
    enabled: bool,
    config: &Value,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO kernel_plugin_state (plugin, enabled, config, updated_at) VALUES (?, ?, ?, ?) \
         ON CONFLICT(plugin) DO UPDATE SET enabled = excluded.enabled, config = excluded.config, \
         updated_at = excluded.updated_at",
    )
    .bind(id)
    .bind(enabled)
    .bind(config.to_string())
    .bind(now_ms())
    .execute(pool)
    .await?;
    Ok(())
}

/// Records `plugin` as the owner of `tables` in the ownership map. Fails if another plugin owns one of them.
pub(crate) async fn claim_tables(pool: &SqlitePool, plugin: &str, tables: &[String]) -> Result<()> {
    if tables.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    for t in tables {
        let owner: Option<String> =
            sqlx::query_scalar("SELECT plugin FROM kernel_table_owner WHERE name = ?")
                .bind(t)
                .fetch_optional(&mut *tx)
                .await?;
        match owner {
            Some(o) if o != plugin => {
                return Err(
                    KernelError::Conflict(format!("table {t} is already owned by {o}")).into(),
                )
            }
            Some(_) => {}
            None => {
                sqlx::query(
                    "INSERT INTO kernel_table_owner (name, plugin, adopted_at) VALUES (?, ?, ?)",
                )
                .bind(t)
                .bind(plugin)
                .bind(now_ms())
                .execute(&mut *tx)
                .await?;
            }
        }
    }
    tx.commit().await?;
    Ok(())
}

/// The ownership map: adopted table → plugin.
pub(crate) async fn table_owners(pool: &SqlitePool) -> Result<Vec<(String, String)>> {
    Ok(
        sqlx::query_as("SELECT name, plugin FROM kernel_table_owner ORDER BY name")
            .fetch_all(pool)
            .await?,
    )
}

pub(crate) async fn append_event(
    pool: &SqlitePool,
    name: &str,
    version: u32,
    payload: &Value,
) -> Result<i64> {
    let r = sqlx::query(
        "INSERT INTO kernel_event_log (ts, type, version, payload) VALUES (?, ?, ?, ?)",
    )
    .bind(now_ms())
    .bind(name)
    .bind(version as i64)
    .bind(payload.to_string())
    .execute(pool)
    .await?;
    Ok(r.last_insert_rowid())
}

pub(crate) async fn advance_cursor(
    pool: &SqlitePool,
    plugin: &str,
    key: &str,
    seq: i64,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO kernel_event_cursor (plugin, type, seq) VALUES (?, ?, ?) \
         ON CONFLICT(plugin, type) DO UPDATE SET seq = max(seq, excluded.seq)",
    )
    .bind(plugin)
    .bind(key)
    .bind(seq)
    .execute(pool)
    .await?;
    Ok(())
}

pub(crate) async fn cursor(pool: &SqlitePool, plugin: &str, key: &str) -> Result<Option<i64>> {
    Ok(
        sqlx::query_scalar("SELECT seq FROM kernel_event_cursor WHERE plugin = ? AND type = ?")
            .bind(plugin)
            .bind(key)
            .fetch_optional(pool)
            .await?,
    )
}

pub(crate) async fn events_after(
    pool: &SqlitePool,
    name: &str,
    version: u32,
    after: i64,
    limit: i64,
) -> Result<Vec<(i64, Value)>> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT seq, payload FROM kernel_event_log WHERE type = ? AND version = ? AND seq > ? ORDER BY seq LIMIT ?",
    )
    .bind(name)
    .bind(version as i64)
    .bind(after)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|(s, p)| Ok((s, serde_json::from_str(&p)?)))
        .collect()
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Drops the plugin's tables and views (through the authorizer, so only its own) and deletes its kernel rows.
pub(crate) async fn purge(
    main: &SqlitePool,
    plugin_pool: &SqlitePool,
    id: &str,
    prefix: &str,
) -> Result<Vec<String>> {
    let objects: Vec<(String, String)> = sqlx::query_as(
        "SELECT name, type FROM sqlite_master WHERE type IN ('table', 'view') \
         AND lower(substr(name, 1, ?)) = ? ORDER BY type DESC, name",
    )
    .bind(prefix.len() as i64)
    .bind(prefix)
    .fetch_all(main)
    .await?;
    let mut conn = plugin_pool.acquire().await?;
    let guard = PolicyGuard::new(
        &mut conn,
        Policy::Plugin(std::sync::Arc::new(Namespace::new(prefix, &[]))),
    )
    .await?;
    let mut dropped = Vec::new();
    // Views first ("view" sorts after "table", hence DESC), then tables; indexes go with their tables.
    for (name, kind) in objects {
        let sql = format!(
            "DROP {} IF EXISTS {}",
            if kind == "view" { "VIEW" } else { "TABLE" },
            quote_ident(&name)
        );
        sqlx::query(&sql)
            .persistent(false)
            .execute(&mut *conn)
            .await?;
        dropped.push(name);
    }
    drop(guard);
    let mut tx = main.begin().await?;
    for table in [
        "kernel_kv",
        "kernel_plugin_migrations",
        "kernel_event_cursor",
        "kernel_plugin_state",
        "kernel_hook_token",
        "kernel_table_owner",
    ] {
        sqlx::query(&format!("DELETE FROM {table} WHERE plugin = ?"))
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(dropped)
}

/// One plugin migration. Versions start at 1 and increase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migration {
    pub version: i64,
    pub name: String,
    pub sql: String,
}

impl Migration {
    pub fn new(version: i64, name: impl Into<String>, sql: impl Into<String>) -> Migration {
        Migration {
            version,
            name: name.into(),
            sql: sql.into(),
        }
    }

    /// Reads `NNNN_name.sql` files from a directory (WASM and process plugins ship them in their pack).
    pub fn load_dir(dir: &Path) -> Result<Vec<Migration>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let Some(file) = path.file_name().and_then(|f| f.to_str()) else {
                continue;
            };
            let Some(stem) = file.strip_suffix(".sql") else {
                continue;
            };
            let (num, name) = stem.split_once('_').unwrap_or((stem, ""));
            let version: i64 = num
                .parse()
                .map_err(|_| anyhow::anyhow!("migration file {file}: expected NNNN_name.sql"))?;
            out.push(Migration::new(
                version,
                name,
                std::fs::read_to_string(&path)?,
            ));
        }
        out.sort_by_key(|m| m.version);
        Ok(out)
    }
}

/// A plugin's own tables. Every statement is checked twice: statically (sqlparser) and by SQLite's authorizer.
#[derive(Clone)]
pub struct PluginDb {
    ctx: Ctx,
}

impl PluginDb {
    pub(crate) fn new(ctx: Ctx) -> PluginDb {
        PluginDb { ctx }
    }

    /// The prefix every table, view and index name must start with, e.g. `p_ai_mind__`.
    pub fn prefix(&self) -> &str {
        &self.ctx.shared.prefix
    }

    /// App tables this plugin adopted (`[storage] adopt`): readable and writable, never altered or dropped.
    pub fn adopted(&self) -> &[String] {
        &self.ctx.shared.manifest.adopt
    }

    fn namespace(&self) -> std::sync::Arc<Namespace> {
        self.ctx.shared.namespace.clone()
    }

    fn pool(&self) -> Result<SqlitePool> {
        Ok(self.ctx.kernel()?.plugin_pool.clone())
    }

    fn check(&self, sql: &str, mode: SqlMode) -> Result<()> {
        if let Err(e) = check_sql_in(sql, &self.namespace(), mode) {
            let _ = self.ctx.deny(format!("sql:{}", self.prefix()));
            return Err(e.into());
        }
        Ok(())
    }

    /// Applies pending migrations, each in its own transaction. An applied migration whose text changed is an
    /// error. Returns how many were applied.
    pub async fn migrate(&self, migrations: &[Migration]) -> Result<usize> {
        let mut last = 0;
        for m in migrations {
            if m.version <= last {
                return Err(KernelError::SqlRejected(format!(
                    "migration versions must increase (at {})",
                    m.version
                ))
                .into());
            }
            last = m.version;
            self.check(&m.sql, SqlMode::Script)?;
        }
        let k = self.ctx.kernel()?;
        let applied: HashMap<i64, String> = sqlx::query_as::<_, (i64, String)>(
            "SELECT version, checksum FROM kernel_plugin_migrations WHERE plugin = ?",
        )
        .bind(self.ctx.id())
        .fetch_all(&k.pool)
        .await?
        .into_iter()
        .collect();
        let pool = self.pool()?;
        let ns = self.namespace();
        let mut count = 0;
        for m in migrations {
            let sum = checksum(&m.sql);
            if let Some(have) = applied.get(&m.version) {
                if *have != sum {
                    return Err(KernelError::Conflict(format!(
                        "migration {} of {} changed after it was applied",
                        m.version,
                        self.ctx.id()
                    ))
                    .into());
                }
                continue;
            }
            let mut conn = pool.acquire().await?;
            let guard = PolicyGuard::new(&mut conn, Policy::Plugin(ns.clone())).await?;
            sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
            let applied = async {
                sqlx::Executor::execute(&mut *conn, sqlx::raw_sql(&m.sql)).await.map_err(map_sql_err)?;
                guard.switch(Policy::Kernel);
                sqlx::query(
                    "INSERT INTO kernel_plugin_migrations (plugin, version, checksum, applied_at) VALUES (?, ?, ?, ?)",
                )
                .bind(self.ctx.id())
                .bind(m.version)
                .bind(&sum)
                .bind(now_ms())
                .execute(&mut *conn)
                .await?;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            match applied {
                Ok(()) => {
                    sqlx::query("COMMIT").execute(&mut *conn).await?;
                }
                Err(e) => {
                    let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                    return Err(e);
                }
            }
            drop(guard);
            tracing::info!(plugin = %self.ctx.id(), version = m.version, name = %m.name, "plugin migration applied");
            count += 1;
        }
        Ok(count)
    }

    /// Checks `sql`, then takes a plugin-pool connection with this plugin's policy set. The guard is declared
    /// after the connection, so it is dropped first and the policy is cleared before the connection goes back.
    async fn prepare(&self, sql: &str) -> Result<(PoolConnection<Sqlite>, PolicyGuard)> {
        self.check(sql, SqlMode::Single)?;
        let pool = self.pool()?;
        let mut conn = pool.acquire().await?;
        let guard = PolicyGuard::new(&mut conn, Policy::Plugin(self.namespace())).await?;
        Ok((conn, guard))
    }

    /// Runs one statement and returns the number of rows changed.
    pub async fn execute(&self, sql: &str, args: &[Value]) -> Result<u64> {
        let (mut conn, guard) = self.prepare(sql).await?;
        let r = bind(sql, args)
            .execute(&mut *conn)
            .await
            .map_err(map_sql_err)?;
        drop(guard);
        Ok(r.rows_affected())
    }

    /// Runs one query and returns its rows as JSON objects. BLOBs come back base64-encoded.
    pub async fn fetch_all(&self, sql: &str, args: &[Value]) -> Result<Vec<Map<String, Value>>> {
        let (mut conn, guard) = self.prepare(sql).await?;
        let rows = bind(sql, args)
            .fetch_all(&mut *conn)
            .await
            .map_err(map_sql_err)?;
        drop(guard);
        Ok(rows.iter().map(row_json).collect())
    }

    pub async fn fetch_optional(
        &self,
        sql: &str,
        args: &[Value],
    ) -> Result<Option<Map<String, Value>>> {
        let (mut conn, guard) = self.prepare(sql).await?;
        let row = bind(sql, args)
            .fetch_optional(&mut *conn)
            .await
            .map_err(map_sql_err)?;
        drop(guard);
        Ok(row.as_ref().map(row_json))
    }

    /// The plugin's tables and views.
    pub async fn tables(&self) -> Result<Vec<String>> {
        let k = self.ctx.kernel()?;
        Ok(sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type IN ('table', 'view') AND lower(substr(name, 1, ?)) = ? ORDER BY name",
        )
        .bind(self.prefix().len() as i64)
        .bind(self.prefix())
        .fetch_all(&k.pool)
        .await?)
    }
}

fn bind<'q>(sql: &'q str, args: &[Value]) -> sqlx::query::Query<'q, Sqlite, SqliteArguments<'q>> {
    let mut q = sqlx::query(sql).persistent(false);
    for a in args {
        q = match a {
            Value::Null => q.bind(None::<String>),
            Value::Bool(b) => q.bind(*b),
            Value::Number(n) => match n.as_i64() {
                Some(i) => q.bind(i),
                None => q.bind(n.as_f64()),
            },
            Value::String(s) => q.bind(s.clone()),
            other => q.bind(other.to_string()),
        };
    }
    q
}

fn map_sql_err(e: sqlx::Error) -> anyhow::Error {
    match &e {
        sqlx::Error::Database(d) if is_auth_denial(d.message()) => {
            KernelError::SqlRejected(format!("refused by the authorizer: {}", d.message())).into()
        }
        _ => e.into(),
    }
}

/// SQLite reports authorizer denials as "not authorized", or "access to t.c is prohibited" for column reads.
fn is_auth_denial(msg: &str) -> bool {
    msg.contains("not authorized") || msg.contains("is prohibited")
}

fn row_json(row: &SqliteRow) -> Map<String, Value> {
    use base64::Engine as _;
    let mut out = Map::new();
    for (i, col) in row.columns().iter().enumerate() {
        let v = match row.try_get_raw(i) {
            Ok(raw) if raw.is_null() => Value::Null,
            Ok(raw) => match raw.type_info().name() {
                "INTEGER" => row
                    .try_get::<i64, _>(i)
                    .map(Value::from)
                    .unwrap_or(Value::Null),
                "REAL" => row
                    .try_get::<f64, _>(i)
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                    .map(Value::Number)
                    .unwrap_or(Value::Null),
                "BLOB" => row
                    .try_get::<Vec<u8>, _>(i)
                    .map(|b| Value::String(base64::engine::general_purpose::STANDARD.encode(b)))
                    .unwrap_or(Value::Null),
                _ => row
                    .try_get::<String, _>(i)
                    .map(Value::String)
                    .unwrap_or(Value::Null),
            },
            Err(_) => Value::Null,
        };
        out.insert(col.name().to_string(), v);
    }
    out
}

/// A plugin's key-value store (`kernel_kv`), JSON values.
#[derive(Clone)]
pub struct Kv {
    ctx: Ctx,
}

impl Kv {
    pub(crate) fn new(ctx: Ctx) -> Kv {
        Kv { ctx }
    }

    fn check_key(key: &str) -> Result<()> {
        if key.is_empty() || key.len() > 256 {
            return Err(KernelError::Conflict("KV keys are 1 to 256 bytes".into()).into());
        }
        Ok(())
    }

    pub async fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        Self::check_key(key)?;
        let k = self.ctx.kernel()?;
        let v: Option<String> =
            sqlx::query_scalar("SELECT value FROM kernel_kv WHERE plugin = ? AND key = ?")
                .bind(self.ctx.id())
                .bind(key)
                .fetch_optional(&k.pool)
                .await?;
        Ok(match v {
            Some(s) => Some(serde_json::from_str(&s)?),
            None => None,
        })
    }

    /// Stores `value` as JSON. The value is serialized before the returned future runs, so it need not outlive it.
    pub fn set<T: Serialize + ?Sized>(
        &self,
        key: &str,
        value: &T,
    ) -> impl std::future::Future<Output = Result<()>> + Send + 'static {
        let json = serde_json::to_string(value);
        let key = key.to_string();
        let kv = self.clone();
        async move { kv.set_json(&key, json?).await }
    }

    async fn set_json(&self, key: &str, json: String) -> Result<()> {
        Self::check_key(key)?;
        let k = self.ctx.kernel()?;
        if json.len() > k.limits.kv_max_value {
            return Err(KernelError::Conflict(format!(
                "KV value over {} bytes",
                k.limits.kv_max_value
            ))
            .into());
        }
        sqlx::query(
            "INSERT INTO kernel_kv (plugin, key, value, updated_at) VALUES (?, ?, ?, ?) \
             ON CONFLICT(plugin, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(self.ctx.id())
        .bind(key)
        .bind(json)
        .bind(now_ms())
        .execute(&k.pool)
        .await?;
        Ok(())
    }

    /// Deletes a key; true when it existed.
    pub async fn delete(&self, key: &str) -> Result<bool> {
        Self::check_key(key)?;
        let k = self.ctx.kernel()?;
        let r = sqlx::query("DELETE FROM kernel_kv WHERE plugin = ? AND key = ?")
            .bind(self.ctx.id())
            .bind(key)
            .execute(&k.pool)
            .await?;
        Ok(r.rows_affected() > 0)
    }

    /// Keys starting with `prefix`, sorted.
    pub async fn keys(&self, prefix: &str) -> Result<Vec<String>> {
        let k = self.ctx.kernel()?;
        let keys: Vec<String> = sqlx::query_scalar(
            "SELECT key FROM kernel_kv WHERE plugin = ? AND substr(key, 1, ?) = ? ORDER BY key",
        )
        .bind(self.ctx.id())
        .bind(prefix.chars().count() as i64)
        .bind(prefix)
        .fetch_all(&k.pool)
        .await?;
        Ok(keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn exec(conn: &mut sqlx::SqliteConnection, sql: &str) -> Result<(), sqlx::Error> {
        sqlx::Executor::execute(conn, sqlx::raw_sql(sql))
            .await
            .map(|_| ())
    }

    fn denied(r: Result<(), sqlx::Error>) -> bool {
        matches!(r, Err(sqlx::Error::Database(d)) if is_auth_denial(d.message()))
    }

    /// The authorizer alone, without the static check in front of it.
    #[tokio::test]
    async fn authorizer_confines_plugin_sql() {
        let (main, path) = crate::testing::temp_pool().await.unwrap();
        migrate_kernel(&main).await.unwrap();
        sqlx::query("CREATE TABLE trades (id INTEGER, secret TEXT)")
            .execute(&main)
            .await
            .unwrap();
        let pp = plugin_pool(&main).await.unwrap();
        let mut conn = pp.acquire().await.unwrap();

        // No policy: everything is denied, even the plugin's own tables.
        assert!(denied(
            exec(&mut conn, "CREATE TABLE p_a_b__t (id INTEGER)").await
        ));

        let ns = || std::sync::Arc::new(Namespace::new("p_a_b__", &[]));
        let guard = PolicyGuard::new(&mut conn, Policy::Plugin(ns()))
            .await
            .unwrap();
        exec(
            &mut conn,
            "CREATE TABLE p_a_b__t (id INTEGER PRIMARY KEY AUTOINCREMENT, v TEXT)",
        )
        .await
        .unwrap();
        exec(&mut conn, "CREATE INDEX p_a_b__t_v ON p_a_b__t (v)")
            .await
            .unwrap();
        exec(&mut conn, "INSERT INTO p_a_b__t (v) VALUES ('x')")
            .await
            .unwrap();
        exec(&mut conn, "CREATE VIEW p_a_b__v AS SELECT v FROM p_a_b__t")
            .await
            .unwrap();
        exec(&mut conn, "SELECT * FROM p_a_b__v").await.unwrap();
        exec(&mut conn, "ALTER TABLE p_a_b__t ADD COLUMN w TEXT")
            .await
            .unwrap();
        exec(&mut conn, "UPDATE p_a_b__t SET w = upper(v)")
            .await
            .unwrap();

        for sql in [
            "SELECT * FROM trades",
            "SELECT * FROM p_a_b__t WHERE id IN (SELECT id FROM trades)",
            "INSERT INTO p_a_b__t (v) SELECT secret FROM trades",
            "DELETE FROM kernel_kv",
            "CREATE TABLE other (id INTEGER)",
            "CREATE INDEX p_a_b__i ON trades (id)",
            "ALTER TABLE trades ADD COLUMN x TEXT",
            "DROP TABLE trades",
            "PRAGMA table_info(trades)",
            "ATTACH DATABASE ':memory:' AS x",
            "CREATE TEMP TABLE p_a_b__tmp (id INTEGER)",
            "CREATE TRIGGER p_a_b__trg AFTER INSERT ON p_a_b__t BEGIN SELECT 1; END",
            "SELECT load_extension('x')",
        ] {
            assert!(
                denied(exec(&mut conn, sql).await),
                "should be denied: {sql}"
            );
        }
        // SQLite does not check a view's body at CREATE VIEW (the static check does), but reading through it is
        // checked table by table.
        exec(&mut conn, "CREATE VIEW p_a_b__w AS SELECT * FROM trades")
            .await
            .unwrap();
        assert!(denied(exec(&mut conn, "SELECT * FROM p_a_b__w").await));
        // A view made by the kernel over an app table does not lend the plugin its rights.
        guard.switch(Policy::Kernel);
        exec(
            &mut conn,
            "CREATE VIEW p_a_b__leak AS SELECT secret FROM trades",
        )
        .await
        .unwrap();
        guard.switch(Policy::Plugin(ns()));
        assert!(denied(exec(&mut conn, "SELECT * FROM p_a_b__leak").await));
        drop(guard);
        assert!(
            denied(exec(&mut conn, "SELECT * FROM p_a_b__t").await),
            "cleared on drop"
        );
        drop(conn);
        drop(pp);
        drop(main);
        for s in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{s}", path.display()));
        }
    }
}
