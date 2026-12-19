//! SQLite authorizer for the plugin connection pool.
//!
//! Plugin SQL runs only on a dedicated pool whose connections carry an authorizer callback. Before each use the
//! kernel sets the connection's policy (which plugin prefix is allowed); SQLite then asks the callback about
//! every table read, write and DDL action while it prepares a statement. With no policy set, everything but
//! transaction control is denied, so a statement left over from a cancelled call cannot run with any rights.

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::panic::catch_unwind;
use std::sync::{Arc, LazyLock, RwLock};

use libsqlite3_sys as ffi;
use sqlx::SqliteConnection;

use super::guard::Namespace;

#[derive(Clone, Debug)]
pub(crate) enum Policy {
    /// Kernel bookkeeping: everything allowed.
    Kernel,
    /// Only tables, views and indexes in this namespace (rows only for adopted tables).
    Plugin(Arc<Namespace>),
}

static POLICIES: LazyLock<RwLock<HashMap<usize, Policy>>> = LazyLock::new(Default::default);

fn set(key: usize, p: Option<Policy>) {
    let mut map = POLICIES.write().unwrap_or_else(|e| e.into_inner());
    match p {
        Some(p) => {
            map.insert(key, p);
        }
        None => {
            map.remove(&key);
        }
    }
}

/// Holds a connection's policy; clears it (deny all) on drop, including when the future is cancelled.
pub(crate) struct PolicyGuard {
    key: usize,
}

impl PolicyGuard {
    pub(crate) async fn new(
        conn: &mut SqliteConnection,
        p: Policy,
    ) -> Result<PolicyGuard, sqlx::Error> {
        let key = {
            let mut h = conn.lock_handle().await?;
            h.as_raw_handle().as_ptr() as usize
        };
        set(key, Some(p));
        Ok(PolicyGuard { key })
    }

    pub(crate) fn switch(&self, p: Policy) {
        set(self.key, Some(p));
    }
}

impl Drop for PolicyGuard {
    fn drop(&mut self) {
        set(self.key, None);
    }
}

/// Installs the authorizer on a fresh connection of the plugin pool.
pub(crate) async fn install(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    let mut h = conn.lock_handle().await?;
    let raw = h.as_raw_handle().as_ptr();
    let key = raw as usize;
    set(key, None);
    // SAFETY: `raw` is a live connection handle and the lock guarantees the worker thread is not using it.
    // The user-data pointer is only used as a map key, never dereferenced.
    let rc = unsafe { ffi::sqlite3_set_authorizer(raw, Some(authorize), key as *mut c_void) };
    if rc != ffi::SQLITE_OK {
        return Err(sqlx::Error::Protocol(format!(
            "sqlite3_set_authorizer failed: {rc}"
        )));
    }
    Ok(())
}

unsafe fn opt(p: *const c_char) -> Option<String> {
    if p.is_null() {
        None
    } else {
        // SAFETY: SQLite passes NUL-terminated strings valid for the duration of the callback.
        Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
    }
}

unsafe extern "C" fn authorize(
    user: *mut c_void,
    action: c_int,
    a1: *const c_char,
    a2: *const c_char,
    a3: *const c_char,
    _a4: *const c_char,
) -> c_int {
    // SAFETY: see `opt`.
    let (a1, a2, a3) = unsafe { (opt(a1), opt(a2), opt(a3)) };
    let key = user as usize;
    // Never unwind into C.
    match catch_unwind(|| decide(key, action, a1.as_deref(), a2.as_deref(), a3.as_deref())) {
        Ok(true) => ffi::SQLITE_OK,
        _ => ffi::SQLITE_DENY,
    }
}

fn decide(key: usize, action: c_int, a1: Option<&str>, a2: Option<&str>, a3: Option<&str>) -> bool {
    // Transaction control is always allowed: the static check keeps plugins from issuing it, and the pool must
    // be able to roll back a connection it gets back.
    if action == ffi::SQLITE_TRANSACTION || action == ffi::SQLITE_SAVEPOINT {
        return true;
    }
    let policy = POLICIES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned();
    match policy {
        None => false,
        Some(Policy::Kernel) => true,
        Some(Policy::Plugin(ns)) => plugin_allows(&ns, action, a1, a2, a3),
    }
}

fn lower(s: Option<&str>) -> Option<String> {
    s.map(str::to_ascii_lowercase)
}

/// Is `index` the implicit index SQLite makes for a `PRIMARY KEY` (other than an INTEGER rowid alias) or
/// `UNIQUE` constraint of `table`, and is `table` the plugin's own? SQLite names those
/// `sqlite_autoindex_<table>_<n>` and asks the authorizer about them while it runs `CREATE TABLE` (and
/// `ALTER TABLE`). Only the exact name for the exact table passes: the table in the name must be the table the
/// index is on, it must be in the plugin's namespace, and `<n>` must be a number. A plugin cannot create an
/// index with this name itself: SQLite reserves `sqlite_` names, and the static check refuses names outside the
/// prefix.
fn own_autoindex(ns: &Namespace, index: Option<&str>, table: Option<&str>) -> bool {
    let (Some(index), Some(table)) = (lower(index), lower(table)) else {
        return false;
    };
    let Some(rest) = index.strip_prefix("sqlite_autoindex_") else {
        return false;
    };
    let Some((t, n)) = rest.rsplit_once('_') else {
        return false;
    };
    t == table
        && ns.owns(&table)
        && !n.is_empty()
        && n.len() <= 6
        && n.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn plugin_allows(
    ns: &Namespace,
    action: c_int,
    a1: Option<&str>,
    a2: Option<&str>,
    a3: Option<&str>,
) -> bool {
    let own = |n: Option<&str>| n.is_some_and(|n| ns.owns(n));
    let adopted = |n: Option<&str>| n.is_some_and(|n| ns.adopts(n));
    // SQLite touches its own schema tables while running DDL and AUTOINCREMENT; the static check keeps plugins
    // from naming them directly.
    let internal = |n: Option<&str>| {
        matches!(
            lower(n).as_deref(),
            Some("sqlite_master" | "sqlite_schema" | "sqlite_sequence")
        )
    };
    let main_db = |db: Option<&str>| db.is_none_or(|d| d == "main");
    // ALTER TABLE ... DROP COLUMN / RENAME also read and rewrite the temp schema's catalogue for objects that
    // refer to the table. A plugin connection has no temp objects (CREATE TEMP is refused), so this reveals and
    // changes nothing; the static check keeps plugins from naming the catalogue themselves.
    let temp_catalogue = |n: Option<&str>, db: Option<&str>| {
        db == Some("temp")
            && matches!(
                lower(n).as_deref(),
                Some("sqlite_temp_master" | "sqlite_temp_schema")
            )
    };
    match action {
        ffi::SQLITE_SELECT | ffi::SQLITE_RECURSIVE => true,
        ffi::SQLITE_READ | ffi::SQLITE_UPDATE if temp_catalogue(a1, a3) => true,
        ffi::SQLITE_READ | ffi::SQLITE_INSERT | ffi::SQLITE_UPDATE | ffi::SQLITE_DELETE => {
            main_db(a3)
                && (own(a1)
                    || adopted(a1)
                    || internal(a1)
                    || (action == ffi::SQLITE_READ
                        && a1.zip(a2).is_some_and(|(t, c)| ns.reads_parent_key(t, c))))
        }
        ffi::SQLITE_CREATE_TABLE
        | ffi::SQLITE_DROP_TABLE
        | ffi::SQLITE_CREATE_VIEW
        | ffi::SQLITE_DROP_VIEW => main_db(a3) && own(a1),
        ffi::SQLITE_CREATE_INDEX | ffi::SQLITE_DROP_INDEX => {
            main_db(a3) && own(a2) && (own(a1) || own_autoindex(ns, a1, a2))
        }
        // CREATE INDEX asks for REINDEX of the new index.
        ffi::SQLITE_REINDEX => main_db(a3) && (own(a1) || own_autoindex(ns, a1, a2)),
        // ALTER TABLE: database name, then table name.
        ffi::SQLITE_ALTER_TABLE => main_db(a1) && own(a2),
        ffi::SQLITE_FUNCTION => !matches!(
            lower(a2).as_deref(),
            Some("load_extension" | "fts3_tokenizer" | "readfile" | "writefile" | "edit")
        ),
        // PRAGMA, ATTACH, DETACH, triggers, temp objects, virtual tables, ANALYZE, and anything new.
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "p_a_b__";

    fn plugin_allows(
        prefix: &str,
        action: c_int,
        a1: Option<&str>,
        a2: Option<&str>,
        a3: Option<&str>,
    ) -> bool {
        super::plugin_allows(&Namespace::new(prefix, &[]), action, a1, a2, a3)
    }

    #[test]
    fn adopted_rows_only() {
        let ns = Namespace::new(P, &["health_days".to_string()]);
        for a in [
            ffi::SQLITE_READ,
            ffi::SQLITE_INSERT,
            ffi::SQLITE_UPDATE,
            ffi::SQLITE_DELETE,
        ] {
            assert!(super::plugin_allows(
                &ns,
                a,
                Some("health_days"),
                None,
                Some("main")
            ));
            assert!(!super::plugin_allows(
                &ns,
                a,
                Some("accounts"),
                None,
                Some("main")
            ));
        }
        assert!(!super::plugin_allows(
            &ns,
            ffi::SQLITE_DROP_TABLE,
            Some("health_days"),
            None,
            Some("main")
        ));
        assert!(!super::plugin_allows(
            &ns,
            ffi::SQLITE_ALTER_TABLE,
            Some("main"),
            Some("health_days"),
            None
        ));
        assert!(!super::plugin_allows(
            &ns,
            ffi::SQLITE_CREATE_INDEX,
            Some("p_a_b__i"),
            Some("health_days"),
            Some("main")
        ));
    }

    #[test]
    fn foreign_key_parents_of_adopted_tables() {
        let read = |ns: &Namespace, t: &str, c: &str| {
            super::plugin_allows(ns, ffi::SQLITE_READ, Some(t), Some(c), Some("main"))
        };
        let notes = Namespace::new(P, &["trip_notes".to_string()]);
        assert!(read(&notes, "accounts", "id"), "the FK check of trip_notes");
        assert!(!read(&notes, "accounts", "label"));
        assert!(!read(&notes, "accounts", "secret"));
        assert!(!super::plugin_allows(
            &notes,
            ffi::SQLITE_UPDATE,
            Some("accounts"),
            Some("id"),
            Some("main")
        ));
        let other = Namespace::new(P, &["health_days".to_string()]);
        assert!(!read(&other, "accounts", "id"));
    }

    #[test]
    fn temp_catalogue_for_alter_table_only() {
        let t = |a, n| plugin_allows(P, a, Some(n), None, Some("temp"));
        assert!(t(ffi::SQLITE_READ, "sqlite_temp_master"));
        assert!(!t(ffi::SQLITE_INSERT, "sqlite_temp_master"));
        assert!(t(ffi::SQLITE_UPDATE, "sqlite_temp_master"));
        assert!(!t(ffi::SQLITE_DELETE, "sqlite_temp_master"));
        assert!(!t(ffi::SQLITE_READ, "p_a_b__t"));
        assert!(!plugin_allows(
            P,
            ffi::SQLITE_READ,
            Some("sqlite_temp_master"),
            None,
            Some("main")
        ));
    }

    #[test]
    fn autoindexes_of_own_tables_only() {
        let ns = Namespace::new(P, &["health_days".to_string()]);
        let ok = |i: &str, t: &str| {
            super::plugin_allows(
                &ns,
                ffi::SQLITE_CREATE_INDEX,
                Some(i),
                Some(t),
                Some("main"),
            )
        };
        assert!(ok("sqlite_autoindex_p_a_b__t_1", "p_a_b__t"));
        assert!(ok("sqlite_autoindex_p_a_b__t_12", "p_a_b__t"));
        assert!(ok("SQLITE_AUTOINDEX_P_A_B__T_2", "p_a_b__T"));
        assert!(ok("sqlite_autoindex_p_a_b__t_x_1", "p_a_b__t_x"));
        // Another table's name, a foreign or adopted table, a missing or odd number, another database.
        assert!(!ok("sqlite_autoindex_p_a_b__u_1", "p_a_b__t"));
        assert!(!ok("sqlite_autoindex_trades_1", "trades"));
        assert!(!ok("sqlite_autoindex_health_days_1", "health_days"));
        assert!(!ok("sqlite_autoindex_p_a_b__t_", "p_a_b__t"));
        assert!(!ok("sqlite_autoindex_p_a_b__t_1x", "p_a_b__t"));
        assert!(!ok("sqlite_autoindex_p_a_b__t", "p_a_b__t"));
        assert!(!ok("sqlite_autoindex_p_a_b__t_1", "trades"));
        assert!(!ok("sqlite_autoindexp_a_b__t_1", "p_a_b__t"));
        assert!(!super::plugin_allows(
            &ns,
            ffi::SQLITE_CREATE_INDEX,
            Some("sqlite_autoindex_p_a_b__t_1"),
            Some("p_a_b__t"),
            Some("temp")
        ));
        assert!(super::plugin_allows(
            &ns,
            ffi::SQLITE_REINDEX,
            Some("sqlite_autoindex_p_a_b__t_1"),
            Some("p_a_b__t"),
            Some("main")
        ));
    }

    #[test]
    fn decisions() {
        assert!(plugin_allows(
            P,
            ffi::SQLITE_READ,
            Some("p_a_b__t"),
            Some("c"),
            Some("main")
        ));
        assert!(!plugin_allows(
            P,
            ffi::SQLITE_READ,
            Some("trades"),
            Some("c"),
            Some("main")
        ));
        assert!(!plugin_allows(
            P,
            ffi::SQLITE_READ,
            Some("p_a_b__t"),
            Some("c"),
            Some("temp")
        ));
        assert!(plugin_allows(
            P,
            ffi::SQLITE_INSERT,
            Some("sqlite_master"),
            None,
            Some("main")
        ));
        assert!(!plugin_allows(
            P,
            ffi::SQLITE_CREATE_TABLE,
            Some("sqlite_master"),
            None,
            Some("main")
        ));
        assert!(plugin_allows(
            P,
            ffi::SQLITE_CREATE_INDEX,
            Some("p_a_b__i"),
            Some("p_a_b__t"),
            Some("main")
        ));
        assert!(!plugin_allows(
            P,
            ffi::SQLITE_CREATE_INDEX,
            Some("p_a_b__i"),
            Some("trades"),
            Some("main")
        ));
        assert!(plugin_allows(
            P,
            ffi::SQLITE_ALTER_TABLE,
            Some("main"),
            Some("p_a_b__t"),
            None
        ));
        assert!(!plugin_allows(
            P,
            ffi::SQLITE_ALTER_TABLE,
            Some("main"),
            Some("trades"),
            None
        ));
        assert!(!plugin_allows(
            P,
            ffi::SQLITE_PRAGMA,
            Some("table_info"),
            None,
            None
        ));
        assert!(!plugin_allows(P, ffi::SQLITE_ATTACH, Some("x"), None, None));
        assert!(!plugin_allows(
            P,
            ffi::SQLITE_CREATE_TRIGGER,
            Some("p_a_b__x"),
            Some("p_a_b__t"),
            Some("main")
        ));
        assert!(!plugin_allows(
            P,
            ffi::SQLITE_FUNCTION,
            None,
            Some("load_extension"),
            None
        ));
        assert!(plugin_allows(
            P,
            ffi::SQLITE_FUNCTION,
            None,
            Some("upper"),
            None
        ));
        assert!(decide(
            usize::MAX,
            ffi::SQLITE_TRANSACTION,
            None,
            None,
            None
        ));
        assert!(!decide(
            usize::MAX,
            ffi::SQLITE_READ,
            Some("p_a_b__t"),
            None,
            Some("main")
        ));
    }
}
