//! Static SQL check: parse with sqlparser (SQLite dialect), allow a fixed set of statement kinds, and refuse any
//! table, view or index name outside the plugin's prefix. SQLite's authorizer then enforces the same rule at
//! prepare time (see `authorizer.rs`), so a parser blind spot cannot widen access.

use std::ops::ControlFlow;

use sqlparser::ast::{
    visit_relations, AlterTableOperation, ObjectName, ObjectType, RenameTableNameKind, Statement,
};
use sqlparser::dialect::SQLiteDialect;
use sqlparser::parser::Parser;

use crate::error::KernelError;

fn reject(msg: impl Into<String>) -> KernelError {
    KernelError::SqlRejected(msg.into())
}

/// What a plugin's SQL may name: tables, views and indexes under its prefix, plus the app tables it adopted
/// (official plugins only), which it may read and write but not alter or drop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Namespace {
    pub prefix: String,
    /// Lower-case names.
    pub adopted: Vec<String>,
}

impl Namespace {
    pub fn new(prefix: impl Into<String>, adopted: &[String]) -> Namespace {
        Namespace {
            prefix: prefix.into(),
            adopted: adopted.iter().map(|t| t.to_ascii_lowercase()).collect(),
        }
    }

    /// Is `name` under the prefix (case-insensitive)?
    pub fn owns(&self, name: &str) -> bool {
        name.to_ascii_lowercase().starts_with(&self.prefix)
    }

    /// Is `name` an adopted table (case-insensitive)?
    pub fn adopts(&self, name: &str) -> bool {
        let n = name.to_ascii_lowercase();
        self.adopted.contains(&n)
    }

    /// May SQLite read `table.column` on this plugin's behalf to check a foreign key of an adopted table? Only the
    /// parent keys listed in [`ADOPTED_FOREIGN_KEYS`]; plugin SQL still cannot name the parent table (the static
    /// check refuses it), so this is reached only by SQLite's own constraint check.
    pub fn reads_parent_key(&self, table: &str, column: &str) -> bool {
        ADOPTED_FOREIGN_KEYS.iter().any(|(child, parent, col)| {
            self.adopts(child)
                && parent.eq_ignore_ascii_case(table)
                && col.eq_ignore_ascii_case(column)
        })
    }
}

/// Foreign keys of adoptable app tables: `(child, parent, parent column)`. A write to the child makes SQLite read
/// the parent key, which the authorizer then sees as a read of the parent.
pub(crate) const ADOPTED_FOREIGN_KEYS: &[(&str, &str, &str)] = &[
    // Migrations 0009 and 0013: a note and a plan belong to an account.
    ("trip_notes", "accounts", "id"),
    ("position_plans", "accounts", "id"),
];

fn check_name(name: &ObjectName, ns: &Namespace, allow_adopted: bool) -> Result<(), KernelError> {
    let prefix = ns.prefix.as_str();
    if name.0.len() != 1 {
        return Err(reject(format!(
            "`{name}`: schema-qualified names are not allowed"
        )));
    }
    let ident = name.0[0]
        .as_ident()
        .ok_or_else(|| reject(format!("`{name}`: not a plain name")))?;
    if ns.owns(&ident.value) || (allow_adopted && ns.adopts(&ident.value)) {
        Ok(())
    } else {
        Err(reject(format!(
            "`{}` is outside this plugin's tables ({prefix}*)",
            ident.value
        )))
    }
}

/// Which statements may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlMode {
    /// One statement (queries and writes at run time).
    Single,
    /// Any number of statements (a migration file).
    Script,
}

/// Checks `sql` for a plugin whose tables start with `prefix`. Returns the number of statements.
pub fn check_sql(sql: &str, prefix: &str, mode: SqlMode) -> Result<usize, KernelError> {
    check_sql_in(sql, &Namespace::new(prefix, &[]), mode)
}

/// Checks `sql` against a plugin's namespace, adopted tables included. Returns the number of statements.
pub fn check_sql_in(sql: &str, ns: &Namespace, mode: SqlMode) -> Result<usize, KernelError> {
    let stmts = Parser::parse_sql(&SQLiteDialect {}, sql)
        .map_err(|e| reject(format!("does not parse: {e}")))?;
    if stmts.is_empty() {
        return Err(reject("no statement"));
    }
    if mode == SqlMode::Single && stmts.len() != 1 {
        return Err(reject("exactly one statement is allowed here"));
    }
    for st in &stmts {
        check_statement(st, ns)?;
    }
    Ok(stmts.len())
}

fn check_statement(st: &Statement, ns: &Namespace) -> Result<(), KernelError> {
    match st {
        Statement::Query(_)
        | Statement::Insert(_)
        | Statement::Update(_)
        | Statement::Delete(_) => {}
        Statement::CreateTable(ct) => {
            if ct.temporary {
                return Err(reject("temporary tables are not allowed"));
            }
            check_name(&ct.name, ns, false)?;
        }
        Statement::CreateIndex(ci) => {
            let name = ci
                .name
                .as_ref()
                .ok_or_else(|| reject("indexes must be named"))?;
            check_name(name, ns, false)?;
            check_name(&ci.table_name, ns, false)?;
        }
        Statement::CreateView(cv) => {
            if cv.temporary {
                return Err(reject("temporary views are not allowed"));
            }
            check_name(&cv.name, ns, false)?;
        }
        Statement::AlterTable(at) => {
            check_name(&at.name, ns, false)?;
            for op in &at.operations {
                if let AlterTableOperation::RenameTable { table_name } = op {
                    let (RenameTableNameKind::As(n) | RenameTableNameKind::To(n)) = table_name;
                    check_name(n, ns, false)?;
                }
            }
        }
        Statement::Drop {
            object_type,
            names,
            temporary,
            ..
        } => {
            if *temporary {
                return Err(reject("temporary objects are not allowed"));
            }
            if !matches!(
                object_type,
                ObjectType::Table | ObjectType::View | ObjectType::Index
            ) {
                return Err(reject(format!("DROP {object_type} is not allowed")));
            }
            for n in names {
                check_name(n, ns, false)?;
            }
        }
        other => {
            let text = other.to_string();
            let head: String = text
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ");
            return Err(reject(format!("`{head}` statements are not allowed")));
        }
    }
    // Every relation the statement reads or writes, in subqueries, CTEs, joins, view bodies and foreign keys.
    // CTE names are relations too, so they must carry the prefix as well.
    let mut bad = None;
    let _ = visit_relations(st, |name| match check_name(name, ns, true) {
        Ok(()) => ControlFlow::Continue(()),
        Err(e) => {
            bad = Some(e);
            ControlFlow::Break(())
        }
    });
    match bad {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "p_acme_x__";

    fn ok(sql: &str) {
        check_sql(sql, P, SqlMode::Script).unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    fn bad(sql: &str) {
        assert!(
            check_sql(sql, P, SqlMode::Script).is_err(),
            "should be rejected: {sql}"
        );
    }

    #[test]
    fn allows_own_tables() {
        ok("CREATE TABLE p_acme_x__notes (id INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL, ts INTEGER)");
        ok("CREATE TABLE IF NOT EXISTS p_acme_x__a (k TEXT PRIMARY KEY, v BLOB) WITHOUT ROWID");
        ok("CREATE TABLE p_acme_x__b (id INTEGER, a_id INTEGER REFERENCES p_acme_x__a(k) ON DELETE CASCADE)");
        ok("CREATE INDEX p_acme_x__notes_ts ON p_acme_x__notes (ts)");
        ok("CREATE UNIQUE INDEX IF NOT EXISTS p_acme_x__u ON p_acme_x__notes (body)");
        ok("CREATE VIEW p_acme_x__v AS SELECT id FROM p_acme_x__notes WHERE ts > 0");
        ok("ALTER TABLE p_acme_x__notes ADD COLUMN tag TEXT");
        ok("ALTER TABLE p_acme_x__notes RENAME TO p_acme_x__notes2");
        ok("DROP TABLE IF EXISTS p_acme_x__notes");
        ok("DROP INDEX p_acme_x__u");
        ok("INSERT INTO p_acme_x__notes (body, ts) VALUES (?, ?)");
        ok("INSERT OR REPLACE INTO p_acme_x__a (k, v) VALUES ('a', 1)");
        ok("INSERT INTO p_acme_x__a (k, v) VALUES ('a', 1) ON CONFLICT(k) DO UPDATE SET v = excluded.v");
        ok("UPDATE p_acme_x__notes SET body = 'x' WHERE id IN (SELECT id FROM p_acme_x__notes LIMIT 1)");
        ok("DELETE FROM p_acme_x__notes WHERE ts < 5");
        ok("SELECT n.id, count(*) FROM p_acme_x__notes n JOIN p_acme_x__a a ON a.k = n.body GROUP BY n.id");
        ok("WITH p_acme_x__recent AS (SELECT * FROM p_acme_x__notes) SELECT * FROM p_acme_x__recent");
        ok("SELECT 1");
        ok("SELECT upper(body) FROM P_ACME_X__NOTES");
        ok("CREATE TABLE p_acme_x__s (id INTEGER) STRICT");
    }

    #[test]
    fn refuses_other_tables() {
        bad("SELECT * FROM trades");
        bad("SELECT * FROM \"trades\"");
        bad("SELECT * FROM [trades]");
        bad("SELECT * FROM `trades`");
        bad("SELECT * FROM main.p_acme_x__notes");
        bad("SELECT * FROM p_acme_x__notes WHERE id IN (SELECT id FROM accounts)");
        bad("SELECT * FROM p_acme_x__notes JOIN accounts ON 1");
        bad("SELECT (SELECT secret FROM accounts LIMIT 1)");
        bad("WITH t AS (SELECT * FROM accounts) SELECT * FROM t");
        bad("WITH t AS (SELECT 1) SELECT * FROM t");
        bad("INSERT INTO p_acme_x__notes (body) SELECT api_secret FROM accounts");
        bad("INSERT INTO trades (id) VALUES (1)");
        bad("UPDATE accounts SET name = 'x'");
        bad("DELETE FROM kernel_kv");
        bad("CREATE TABLE trades2 (id INTEGER)");
        bad("CREATE TABLE p_acme_x__c AS SELECT * FROM accounts");
        bad("CREATE TEMP TABLE p_acme_x__t (id INTEGER)");
        bad("CREATE INDEX p_acme_x__i ON trades (id)");
        bad("CREATE INDEX idx ON p_acme_x__notes (id)");
        bad("CREATE VIEW p_acme_x__v AS SELECT * FROM accounts");
        bad("CREATE VIEW v AS SELECT 1");
        bad("ALTER TABLE trades ADD COLUMN x TEXT");
        bad("ALTER TABLE p_acme_x__notes RENAME TO trades");
        bad("DROP TABLE trades");
        bad("DROP TABLE p_acme_x__a, trades");
        bad("SELECT * FROM sqlite_master");
        bad("SELECT * FROM sqlite_schema");
        bad("SELECT * FROM pragma_table_info('trades')");
        bad("SELECT * FROM p_acme_y__notes");
        bad("SELECT * FROM p_acme_x_notes");
        bad("SELECT * FROM p_acme_x__a WHERE k = (SELECT k FROM p_other__a)");
    }

    #[test]
    fn refuses_other_statements() {
        bad("PRAGMA table_info(trades)");
        bad("PRAGMA writable_schema = 1");
        bad("ATTACH DATABASE '/tmp/x.db' AS x");
        bad("DETACH DATABASE x");
        bad("VACUUM");
        bad("BEGIN");
        bad("COMMIT");
        bad("CREATE TRIGGER p_acme_x__t AFTER INSERT ON p_acme_x__notes BEGIN DELETE FROM trades; END");
        bad("CREATE VIRTUAL TABLE p_acme_x__f USING fts5(body)");
        bad("this is not sql");
        bad("");
    }

    #[test]
    fn adopted_tables_allow_rows_not_ddl() {
        let ns = Namespace::new(P, &["health_days".to_string()]);
        let ok = |sql: &str| {
            check_sql_in(sql, &ns, SqlMode::Script).unwrap_or_else(|e| panic!("{sql}: {e}"))
        };
        let bad = |sql: &str| {
            assert!(
                check_sql_in(sql, &ns, SqlMode::Script).is_err(),
                "should be rejected: {sql}"
            )
        };
        ok("SELECT day, sleep_min FROM health_days ORDER BY day DESC LIMIT 5");
        ok("INSERT INTO health_days (day, ts) VALUES (1, 2) ON CONFLICT (day) DO UPDATE SET ts = excluded.ts");
        ok("UPDATE Health_Days SET ts = 3");
        ok("DELETE FROM health_days WHERE day < 0");
        ok("INSERT INTO p_acme_x__copy SELECT * FROM health_days");
        bad("DROP TABLE health_days");
        bad("ALTER TABLE health_days ADD COLUMN x TEXT");
        bad("CREATE INDEX p_acme_x__i ON health_days (ts)");
        bad("CREATE TABLE health_days (id INTEGER)");
        bad("ALTER TABLE p_acme_x__a RENAME TO health_days");
        bad("SELECT * FROM accounts");
        bad("SELECT * FROM health_days_x");
    }

    #[test]
    fn single_mode() {
        assert!(check_sql("SELECT 1; SELECT 2", P, SqlMode::Single).is_err());
        assert!(check_sql("SELECT 1; DROP TABLE trades", P, SqlMode::Script).is_err());
        assert_eq!(check_sql("SELECT 1", P, SqlMode::Single).unwrap(), 1);
    }
}
