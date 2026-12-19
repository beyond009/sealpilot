//! Migration checks (RFC §11): every statement may only touch the plugin's own
//! `p_<id>_*` tables, indexes, views and triggers.
//!
//! The SQL is parsed with the SQLite dialect. The check is an allowlist: a
//! statement kind that is not explicitly understood here is refused, so a parser
//! upgrade that adds new statement kinds cannot open a hole.

use crate::diag::Diagnostic;
use regex::Regex;
use sqlparser::ast::{
    visit_expressions, visit_relations, visit_statements, AlterTableOperation, ColumnOption, Expr,
    ObjectName, ObjectType, RenameTableNameKind, Statement, TableConstraint,
};
use sqlparser::dialect::SQLiteDialect;
use sqlparser::parser::Parser;
use std::ops::ControlFlow;
use std::sync::LazyLock;

static FILE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9]{4})_([a-z0-9_]+)\.sql$").unwrap());

/// SQLite functions that reach outside the database or the sandbox.
const FORBIDDEN_FUNCTIONS: &[&str] = &[
    "load_extension",
    "readfile",
    "writefile",
    "edit",
    "fts3_tokenizer",
    "sqlite_compileoption_get",
    "sqlite_compileoption_used",
    "zipfile",
    "fsdir",
];

/// Check the files of a migrations directory: names `NNNN_name.sql`, numbered
/// from 0001 without gaps, and each file's SQL. `files` is (file name, contents)
/// sorted by name; `dir` is used for diagnostics.
pub fn check_migrations(dir: &str, files: &[(String, String)], prefix: &str) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    let mut expected = 1u32;
    for (name, sql) in files {
        let path = format!("{dir}/{name}");
        let Some(c) = FILE_RE.captures(name) else {
            d.push(
                Diagnostic::error(
                    "migrations/file-name",
                    format!("`{name}` must be named NNNN_name.sql (lower case)"),
                )
                .in_file(&path),
            );
            continue;
        };
        let n: u32 = c[1].parse().unwrap();
        if n != expected {
            d.push(
                Diagnostic::error(
                    "migrations/sequence",
                    format!("expected migration {expected:04}, found {n:04}"),
                )
                .in_file(&path),
            );
        }
        expected = n + 1;
        d.extend(check_sql(sql, prefix).into_iter().map(|x| x.in_file(&path)));
    }
    d
}

/// Check one migration's SQL against the plugin's table prefix (`p_<id>_`).
pub fn check_sql(sql: &str, prefix: &str) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    let statements = match Parser::parse_sql(&SQLiteDialect {}, sql) {
        Ok(s) => s,
        Err(e) => {
            return vec![Diagnostic::error(
                "migrations/parse",
                format!("SQL does not parse (SQLite dialect): {e}"),
            )]
        }
    };
    if statements.is_empty() {
        d.push(Diagnostic::warning(
            "migrations/empty",
            "migration has no statements",
        ));
    }

    // Every statement, including those nested in trigger bodies.
    let _ = visit_statements(&statements, |s| {
        check_statement(s, prefix, &mut d);
        ControlFlow::<()>::Continue(())
    });

    // Every table referenced from a query, insert, update, delete, view or
    // CREATE TABLE … AS SELECT anywhere in the file.
    let _ = visit_relations(&statements, |name| {
        check_name(name, prefix, "references", &mut d);
        ControlFlow::<()>::Continue(())
    });

    let _ = visit_expressions(&statements, |e| {
        if let Expr::Function(f) = e {
            let fname = f.name.to_string().to_ascii_lowercase();
            let base = fname.rsplit('.').next().unwrap_or(&fname).trim_matches('"');
            if FORBIDDEN_FUNCTIONS.contains(&base) {
                d.push(Diagnostic::error(
                    "migrations/function",
                    format!("function `{base}` is not allowed in migrations"),
                ));
            }
        }
        ControlFlow::<()>::Continue(())
    });

    d.sort_by(|a, b| a.message.cmp(&b.message));
    d.dedup();
    d
}

fn check_statement(s: &Statement, prefix: &str, d: &mut Vec<Diagnostic>) {
    match s {
        Statement::CreateTable(ct) => {
            if ct.temporary {
                d.push(Diagnostic::error(
                    "migrations/temporary",
                    "temporary tables are not allowed in migrations",
                ));
            }
            if ct.like.is_some() || ct.clone.is_some() {
                d.push(Diagnostic::error(
                    "migrations/statement",
                    "CREATE TABLE … LIKE/CLONE is not allowed",
                ));
            }
            check_name(&ct.name, prefix, "creates table", d);
            for col in &ct.columns {
                for opt in &col.options {
                    if let ColumnOption::ForeignKey(fk) = &opt.option {
                        check_name(&fk.foreign_table, prefix, "references (foreign key)", d);
                    }
                }
            }
            for c in &ct.constraints {
                if let TableConstraint::ForeignKey(fk) = c {
                    check_name(&fk.foreign_table, prefix, "references (foreign key)", d);
                }
            }
            for n in ct.inherits.iter().flatten().chain(ct.partition_of.iter()) {
                check_name(n, prefix, "inherits", d);
            }
        }
        Statement::CreateVirtualTable { name, .. } => {
            check_name(name, prefix, "creates virtual table", d)
        }
        Statement::CreateIndex(ci) => {
            match &ci.name {
                Some(n) => check_name(n, prefix, "creates index", d),
                None => d.push(Diagnostic::error(
                    "migrations/statement",
                    "CREATE INDEX needs an explicit name",
                )),
            }
            check_name(&ci.table_name, prefix, "indexes table", d);
        }
        Statement::CreateView(cv) => {
            if cv.materialized {
                d.push(Diagnostic::error(
                    "migrations/statement",
                    "materialized views are not SQLite",
                ));
            }
            check_name(&cv.name, prefix, "creates view", d);
        }
        Statement::CreateTrigger(ct) => {
            if ct.temporary {
                d.push(Diagnostic::error(
                    "migrations/temporary",
                    "temporary triggers are not allowed in migrations",
                ));
            }
            check_name(&ct.name, prefix, "creates trigger", d);
            check_name(&ct.table_name, prefix, "attaches a trigger to", d);
            if let Some(n) = &ct.referenced_table_name {
                check_name(n, prefix, "references", d);
            }
            if ct.exec_body.is_some() {
                d.push(Diagnostic::error(
                    "migrations/statement",
                    "triggers may not EXECUTE functions",
                ));
            }
        }
        Statement::AlterTable(at) => {
            check_name(&at.name, prefix, "alters table", d);
            for op in &at.operations {
                if let AlterTableOperation::RenameTable { table_name } = op {
                    let n = match table_name {
                        RenameTableNameKind::As(n) | RenameTableNameKind::To(n) => n,
                    };
                    check_name(n, prefix, "renames to", d);
                }
            }
        }
        Statement::Drop {
            object_type,
            names,
            temporary,
            table,
            ..
        } => {
            match object_type {
                ObjectType::Table | ObjectType::Index | ObjectType::View => {}
                other => d.push(Diagnostic::error(
                    "migrations/statement",
                    format!("DROP {other} is not allowed in migrations"),
                )),
            }
            if *temporary {
                d.push(Diagnostic::error(
                    "migrations/temporary",
                    "DROP TEMPORARY is not allowed",
                ));
            }
            for n in names {
                check_name(n, prefix, "drops", d);
            }
            if let Some(t) = table {
                check_name(t, prefix, "drops from", d);
            }
        }
        Statement::DropTrigger(dt) => {
            check_name(&dt.trigger_name, prefix, "drops trigger", d);
            if let Some(t) = &dt.table_name {
                check_name(t, prefix, "drops trigger on", d);
            }
        }
        // Targets of these are relations and are checked by `visit_relations`.
        Statement::Insert(_)
        | Statement::Update(_)
        | Statement::Delete(_)
        | Statement::Query(_) => {}
        other => {
            let text = other.to_string();
            let head: String = text
                .split_whitespace()
                .take(3)
                .collect::<Vec<_>>()
                .join(" ");
            d.push(Diagnostic::error(
                "migrations/statement",
                format!(
                    "`{head} …` is not allowed in migrations (allowed: CREATE/ALTER/DROP TABLE, INDEX, VIEW, TRIGGER; INSERT, UPDATE, DELETE, SELECT)"
                ),
            ));
        }
    }
}

fn check_name(name: &ObjectName, prefix: &str, what: &str, d: &mut Vec<Diagnostic>) {
    if name.0.len() != 1 {
        d.push(Diagnostic::error(
            "migrations/qualified-name",
            format!("`{name}`: schema-qualified names are not allowed (no main., temp. or attached databases)"),
        ));
        return;
    }
    let Some(ident) = name.0[0].as_ident() else {
        d.push(Diagnostic::error(
            "migrations/name",
            format!("`{name}`: computed object names are not allowed"),
        ));
        return;
    };
    // SQLite identifiers are case-insensitive.
    let n = ident.value.to_ascii_lowercase();
    if !n.starts_with(prefix) || n.len() == prefix.len() {
        d.push(Diagnostic::error(
            "migrations/namespace",
            format!(
                "statement {what} `{}`, outside the plugin namespace `{prefix}*`",
                ident.value
            ),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "p_acme_x_";

    fn errs(sql: &str) -> Vec<String> {
        check_sql(sql, P)
            .into_iter()
            .filter(|d| d.is_error())
            .map(|d| d.message)
            .collect()
    }

    #[test]
    fn own_namespace_is_fine() {
        let sql = "
            CREATE TABLE p_acme_x_items (id INTEGER PRIMARY KEY, parent INTEGER REFERENCES p_acme_x_items(id));
            CREATE INDEX p_acme_x_items_parent ON p_acme_x_items(parent);
            INSERT INTO p_acme_x_items (id) VALUES (1);
            UPDATE p_acme_x_items SET parent = 1 WHERE id IN (SELECT id FROM p_acme_x_items);
            ALTER TABLE p_acme_x_items ADD COLUMN note TEXT;
            ALTER TABLE p_acme_x_items RENAME TO p_acme_x_things;
            CREATE VIEW p_acme_x_v AS SELECT id FROM p_acme_x_things;
            DROP INDEX p_acme_x_items_parent;
            DROP TABLE IF EXISTS p_acme_x_old;
        ";
        assert_eq!(errs(sql), Vec::<String>::new());
    }

    #[test]
    fn other_tables_are_refused() {
        for sql in [
            "CREATE TABLE trades (x INTEGER);",
            "DROP TABLE trips;",
            "INSERT INTO p_acme_x_a SELECT * FROM fills;",
            "DELETE FROM accounts;",
            "UPDATE settings SET v = 1;",
            "CREATE INDEX p_acme_x_i ON trades(x);",
            "CREATE INDEX idx ON p_acme_x_a(x);",
            "CREATE TABLE p_acme_x_a (id INTEGER REFERENCES accounts(id));",
            "CREATE TABLE p_acme_x_a (id INTEGER, FOREIGN KEY (id) REFERENCES accounts(id));",
            "CREATE VIEW p_acme_x_v AS SELECT * FROM kernel_event_log;",
            "CREATE TABLE main.p_acme_x_a (x INTEGER);",
            "ALTER TABLE p_acme_x_a RENAME TO trades;",
            "CREATE TABLE p_acme_x_ AS SELECT 1;",
            "CREATE TABLE P_ACME_Y_a (x INTEGER);",
            "CREATE TEMP TABLE p_acme_x_t (x INTEGER);",
            "CREATE TRIGGER p_acme_x_t AFTER INSERT ON trades BEGIN DELETE FROM p_acme_x_a; END;",
            "CREATE TRIGGER p_acme_x_t AFTER INSERT ON p_acme_x_a BEGIN DELETE FROM trades; END;",
        ] {
            assert!(!errs(sql).is_empty(), "accepted: {sql}");
        }
    }

    #[test]
    fn dangerous_statements_are_refused() {
        for sql in [
            "PRAGMA writable_schema = 1;",
            "ATTACH DATABASE '/etc/passwd' AS x;",
            "VACUUM;",
            "SELECT load_extension('evil');",
            "INSERT INTO p_acme_x_a VALUES (load_extension('x'));",
            "BEGIN; COMMIT;",
            "not sql at all",
        ] {
            assert!(!errs(sql).is_empty(), "accepted: {sql}");
        }
    }

    #[test]
    fn upper_case_own_prefix_is_fine() {
        assert_eq!(
            errs("CREATE TABLE P_ACME_X_A (x INTEGER);"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn file_sequence() {
        let files = vec![
            (
                "0001_init.sql".to_string(),
                "CREATE TABLE p_acme_x_a (x INTEGER);".to_string(),
            ),
            (
                "0003_more.sql".to_string(),
                "CREATE TABLE p_acme_x_b (x INTEGER);".to_string(),
            ),
            ("4_bad.sql".to_string(), String::new()),
        ];
        let d = check_migrations("migrations", &files, P);
        assert!(d.iter().any(|x| x.code == "migrations/sequence"));
        assert!(d.iter().any(|x| x.code == "migrations/file-name"));
    }
}
