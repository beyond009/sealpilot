//! Migration namespace checks (RFC §11) with the SQLite dialect.

use sp_plugin::sql::{check_migrations, check_sql};

const P: &str = "p_acme_heatmap__";

fn errors(sql: &str) -> Vec<String> {
    check_sql(sql, P)
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.message)
        .collect()
}

#[test]
fn allowed_statements_inside_the_namespace() {
    let sql = r#"
        CREATE TABLE IF NOT EXISTS p_acme_heatmap__cells (
            hour INTEGER PRIMARY KEY,
            pnl REAL NOT NULL DEFAULT 0,
            parent INTEGER REFERENCES p_acme_heatmap__cells(hour) ON DELETE CASCADE
        ) STRICT;
        CREATE UNIQUE INDEX IF NOT EXISTS p_acme_heatmap__cells_pnl ON p_acme_heatmap__cells(pnl);
        CREATE VIEW p_acme_heatmap__best AS SELECT hour FROM p_acme_heatmap__cells ORDER BY pnl DESC LIMIT 1;
        INSERT INTO p_acme_heatmap__cells (hour, pnl) VALUES (0, 0), (1, 0);
        DELETE FROM p_acme_heatmap__cells WHERE hour > 23;
        ALTER TABLE p_acme_heatmap__cells ADD COLUMN trades INTEGER NOT NULL DEFAULT 0;
        DROP VIEW IF EXISTS p_acme_heatmap__best;
    "#;
    assert_eq!(errors(sql), Vec::<String>::new());
}

#[test]
fn every_way_out_of_the_namespace_is_refused() {
    let cases = [
        "CREATE TABLE trades_copy (x INTEGER);",
        "CREATE TABLE p_acme_heatmapx (x INTEGER);",
        // acme.heatmap-x would own p_acme_heatmap_x__*: one underscore is not enough.
        "CREATE TABLE p_acme_heatmap_x (x INTEGER);",
        "CREATE TABLE p_acme_other_x (x INTEGER);",
        "DROP TABLE trips;",
        "DROP TABLE p_acme_heatmap__a, trades;",
        "DROP INDEX idx_trades_ts;",
        "ALTER TABLE trades ADD COLUMN x INTEGER;",
        "ALTER TABLE p_acme_heatmap__a RENAME TO kernel_event_log;",
        "INSERT INTO accounts (label) VALUES ('x');",
        "INSERT INTO p_acme_heatmap__a SELECT * FROM fills;",
        "INSERT INTO p_acme_heatmap__a VALUES ((SELECT api_key FROM secrets));",
        "UPDATE p_acme_heatmap__a SET v = (SELECT label FROM accounts LIMIT 1);",
        "DELETE FROM p_acme_heatmap__a WHERE id IN (SELECT id FROM trades);",
        "REPLACE INTO settings VALUES ('k', 'v');",
        "CREATE VIEW p_acme_heatmap__v AS SELECT * FROM fills;",
        "CREATE TABLE p_acme_heatmap__a AS SELECT * FROM trades;",
        "CREATE INDEX p_acme_heatmap__i ON trades(ts);",
        "CREATE INDEX trades_i ON p_acme_heatmap__a(ts);",
        "CREATE TABLE p_acme_heatmap__a (id INTEGER REFERENCES accounts(id));",
        "CREATE TABLE p_acme_heatmap__a (id INTEGER, FOREIGN KEY (id) REFERENCES accounts(id));",
        "CREATE TRIGGER p_acme_heatmap__t AFTER INSERT ON fills BEGIN SELECT 1; END;",
        "CREATE TRIGGER p_acme_heatmap__t AFTER INSERT ON p_acme_heatmap__a BEGIN DELETE FROM trades; END;",
        "CREATE TRIGGER trades_t AFTER INSERT ON p_acme_heatmap__a BEGIN SELECT 1; END;",
        "CREATE TABLE main.p_acme_heatmap__a (x INTEGER);",
        "CREATE TABLE temp.p_acme_heatmap__a (x INTEGER);",
        "CREATE TEMP TABLE p_acme_heatmap__a (x INTEGER);",
        "CREATE VIRTUAL TABLE notes_fts USING fts5(body);",
        // Not allowed by the kernel even inside the namespace.
        "CREATE VIRTUAL TABLE p_acme_heatmap__fts USING fts5(body);",
        "CREATE TRIGGER p_acme_heatmap__t AFTER INSERT ON p_acme_heatmap__a BEGIN SELECT 1; END;",
        "DROP TRIGGER p_acme_heatmap__t;",
        "ATTACH DATABASE 'other.db' AS other;",
        "DETACH DATABASE other;",
        "PRAGMA writable_schema = 1;",
        "VACUUM;",
        "BEGIN; CREATE TABLE p_acme_heatmap__a (x INTEGER); COMMIT;",
        "SELECT load_extension('/tmp/evil.so');",
        "INSERT INTO p_acme_heatmap__a VALUES (readfile('/etc/passwd'));",
        "CREATE TABLE p_acme_heatmap__a (x INTEGER",
    ];
    for sql in cases {
        assert!(!errors(sql).is_empty(), "accepted: {sql}");
    }
}

#[test]
fn case_insensitive_names() {
    assert!(errors("create table P_Acme_Heatmap__A (x integer);").is_empty());
    assert!(!errors("CREATE TABLE TRADES (x INTEGER);").is_empty());
}

#[test]
fn migration_files() {
    let ok = vec![
        (
            "0001_init.sql".to_string(),
            "CREATE TABLE p_acme_heatmap__a (x INTEGER);".to_string(),
        ),
        (
            "0002_more.sql".to_string(),
            "CREATE TABLE p_acme_heatmap__b (x INTEGER);".to_string(),
        ),
    ];
    assert!(check_migrations("migrations", &ok, P).is_empty());
    let gap = vec![
        (
            "0001_init.sql".to_string(),
            "CREATE TABLE p_acme_heatmap__a (x INTEGER);".to_string(),
        ),
        (
            "0003_more.sql".to_string(),
            "CREATE TABLE p_acme_heatmap__b (x INTEGER);".to_string(),
        ),
    ];
    assert!(check_migrations("migrations", &gap, P)
        .iter()
        .any(|d| d.code == "migrations/sequence"));
    let names = vec![
        ("init.sql".to_string(), String::new()),
        ("0001_Init.sql".to_string(), String::new()),
    ];
    let d = check_migrations("migrations", &names, P);
    assert_eq!(
        d.iter()
            .filter(|x| x.code == "migrations/file-name")
            .count(),
        2
    );
}
