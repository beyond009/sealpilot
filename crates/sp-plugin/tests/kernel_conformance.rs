//! Lint must not accept what the kernel refuses at run time. These tests run
//! the same inputs through `sp-plugin` and `sealpilot-kernel` (until the
//! kernel's manifest types replace `sp_plugin::manifest`).

mod common;

use sealpilot_kernel as kernel;
use sp_plugin::manifest::{self, Profile, Risk};
use sp_plugin::sql::check_sql;

const IDS: &[&str] = &[
    "acme.x",
    "acme.heat-map",
    "a1.b-c.d",
    "x9.y",
    "acme",
    "Acme.x",
    "acme.",
    ".x",
    "acme..x",
    "acme.x_y",
    "acme.-x",
    "acme.x-",
    "acme.a--b",
    "ac me.x",
    "1.2",
    "a.b.c.d.e",
];

#[test]
fn table_prefixes_match() {
    for id in IDS {
        assert_eq!(manifest::table_prefix(id), kernel::table_prefix(id), "{id}");
    }
}

#[test]
fn id_grammar_matches() {
    for id in IDS {
        let ours = manifest::check_id(id, Profile { official: true })
            .iter()
            .all(|d| !d.is_error());
        let theirs = kernel::validate_id(id).is_ok();
        assert_eq!(ours, theirs, "{id}: sp-plugin {ours}, kernel {theirs}");
    }
}

#[test]
fn risk_labels_match() {
    for p in [
        "read:trades",
        "read:trades{accounts=[a,b]}",
        "read:notes",
        "read:tags",
        "read:plans",
        "read:health",
        "read:checkins",
        "read:rules",
        "read:accounts",
        "read:accounts.labels",
        "write:rules",
        "write:notes",
        "write:plans",
        "secrets:sign:exchange",
        "secrets:llm",
        "llm:use",
        "notify:send",
        "net:api.acme.io",
        "route:api",
        "route:hook",
        "ui:ai.tab",
    ] {
        let ours = manifest::parse_permission(p)
            .unwrap_or_else(|e| panic!("{e}"))
            .risk();
        let grants =
            kernel::Grants::parse(&[p]).unwrap_or_else(|e| panic!("kernel refuses {p}: {e}"));
        let theirs = grants.iter().next().unwrap().risk();
        let theirs = match theirs {
            kernel::Risk::Low => Risk::Low,
            kernel::Risk::Medium => Risk::Medium,
            kernel::Risk::High => Risk::High,
        };
        assert_eq!(ours, theirs, "{p}");
    }
}

/// Migrations that pass lint must pass the kernel's guard.
#[test]
fn sql_lint_is_at_least_as_strict_as_the_kernel() {
    let prefix = kernel::table_prefix("acme.heatmap");
    let corpus = [
        "CREATE TABLE p_acme_heatmap__cells (hour INTEGER PRIMARY KEY, pnl REAL NOT NULL DEFAULT 0);",
        "CREATE TABLE IF NOT EXISTS p_acme_heatmap__a (id INTEGER REFERENCES p_acme_heatmap__a(id));",
        "CREATE UNIQUE INDEX p_acme_heatmap__i ON p_acme_heatmap__cells(pnl);",
        "CREATE VIEW p_acme_heatmap__v AS SELECT hour FROM p_acme_heatmap__cells;",
        "CREATE TRIGGER p_acme_heatmap__t AFTER UPDATE ON p_acme_heatmap__cells BEGIN UPDATE p_acme_heatmap__cells SET pnl = 0 WHERE hour = NEW.hour; END;",
        "INSERT INTO p_acme_heatmap__cells (hour, pnl) VALUES (0, 0);",
        "UPDATE p_acme_heatmap__cells SET pnl = 1;",
        "DELETE FROM p_acme_heatmap__cells WHERE hour > 23;",
        "ALTER TABLE p_acme_heatmap__cells ADD COLUMN n INTEGER;",
        "ALTER TABLE p_acme_heatmap__cells RENAME TO p_acme_heatmap__c2;",
        "DROP TABLE IF EXISTS p_acme_heatmap__old;",
        "DROP INDEX IF EXISTS p_acme_heatmap__i;",
        "DROP VIEW IF EXISTS p_acme_heatmap__v;",
        "DROP TRIGGER IF EXISTS p_acme_heatmap__t;",
        "CREATE VIRTUAL TABLE p_acme_heatmap__fts USING fts5(body);",
        "SELECT 1;",
        "CREATE TABLE trades (x INTEGER);",
        "CREATE TABLE p_acme_heatmap_x (x INTEGER);",
        "DROP TABLE trips;",
        "INSERT INTO p_acme_heatmap__a SELECT * FROM fills;",
        "PRAGMA writable_schema = 1;",
        "ATTACH DATABASE 'x.db' AS x;",
        "SELECT load_extension('x');",
        "CREATE TEMP TABLE p_acme_heatmap__t (x INTEGER);",
        "CREATE TABLE main.p_acme_heatmap__a (x INTEGER);",
        "BEGIN; COMMIT;",
    ];
    let mut lint_only = Vec::new();
    for sql in corpus {
        let lint_ok = check_sql(sql, &prefix).iter().all(|d| !d.is_error());
        let kernel_ok = kernel::check_sql(sql, &prefix, kernel::SqlMode::Script).is_ok();
        assert!(
            !lint_ok || kernel_ok,
            "lint accepts but the kernel refuses: {sql}: {:?}",
            kernel::check_sql(sql, &prefix, kernel::SqlMode::Script).err()
        );
        if kernel_ok && !lint_ok {
            lint_only.push(sql);
        }
    }
    eprintln!("refused by lint only (stricter than the kernel): {lint_only:#?}");
}

/// Manifests that pass lint parse in the kernel, `world` key included (see
/// `world_key_is_understood_by_the_kernel`).
#[test]
fn clean_manifests_parse_in_the_kernel() {
    let mut texts = vec![common::MANIFEST.to_string()];
    let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins-examples");
    for e in std::fs::read_dir(&examples).unwrap() {
        let p = e.unwrap().path().join("plugin.toml");
        if p.is_file() {
            texts.push(std::fs::read_to_string(p).unwrap());
        }
    }
    assert!(texts.len() >= 3, "expected the example plugins");
    for text in &texts {
        // Process plugins (plugins-examples/python-stats) are never listed: the kernel must take them, lint not.
        if kernel::Manifest::parse(text).is_ok_and(|m| m.kind == kernel::PluginKind::Process) {
            continue;
        }
        let m = manifest::parse(text).unwrap();
        let d = m.validate(text, Profile::default());
        assert!(d.iter().all(|d| !d.is_error()), "{d:?}\n{text}");
        kernel::Manifest::parse(text).unwrap_or_else(|e| panic!("kernel refuses: {e}\n{text}"));
    }
}

/// The kernel knows `world` too: the same manifest, with it, parses on both sides.
#[test]
fn world_key_is_understood_by_the_kernel() {
    assert!(manifest::parse(common::MANIFEST).is_ok());
    kernel::Manifest::parse(common::MANIFEST)
        .unwrap_or_else(|e| panic!("kernel refuses world: {e}"));
}

/// Lint and the kernel reserve the same official id prefixes.
#[test]
fn reserved_prefixes_match_the_kernel() {
    assert_eq!(manifest::RESERVED_PREFIXES, kernel::RESERVED_PREFIXES);
}
