//! Plugin storage: migrations, namespaced SQL, KV and purge.

use std::sync::{Arc, Mutex};

use sealpilot_kernel::testing::{manifest_toml, test_kernel, FnPlugin};
use sealpilot_kernel::{Ctx, KernelError, Migration, Plugin};
use serde_json::{json, Value};

/// A plugin whose apply stores its ctx, so the test can drive it.
fn holder(id: &str, slot: Arc<Mutex<Option<Ctx>>>) -> Box<dyn Plugin> {
    FnPlugin::new(&manifest_toml(id, ""), move |ctx, _| {
        let slot = slot.clone();
        Box::pin(async move {
            *slot.lock().unwrap() = Some(ctx);
            Ok(())
        })
    })
}

async fn ctx_for(id: &str) -> (sealpilot_kernel::testing::TestKernel, Ctx) {
    let slot = Arc::new(Mutex::new(None));
    let tk = test_kernel()
        .plugin(holder(id, slot.clone()))
        .start()
        .await
        .unwrap();
    tk.enable(id).await.unwrap();
    let ctx = slot.lock().unwrap().clone().unwrap();
    (tk, ctx)
}

fn migrations() -> Vec<Migration> {
    vec![
        Migration::new(
            1,
            "init",
            "CREATE TABLE p_acme_notes__note (id INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL, ts INTEGER);
             CREATE INDEX p_acme_notes__note_ts ON p_acme_notes__note (ts);",
        ),
        Migration::new(2, "tags", "ALTER TABLE p_acme_notes__note ADD COLUMN tag TEXT;"),
    ]
}

#[tokio::test]
async fn migrations_apply_once_and_are_tracked() {
    let (tk, ctx) = ctx_for("acme.notes").await;
    let db = ctx.db();
    assert_eq!(db.prefix(), "p_acme_notes__");
    assert_eq!(db.migrate(&migrations()).await.unwrap(), 2);
    assert_eq!(db.migrate(&migrations()).await.unwrap(), 0, "idempotent");
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT version, checksum FROM kernel_plugin_migrations WHERE plugin = 'acme.notes' ORDER BY version")
            .fetch_all(tk.pool())
            .await
            .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].1.len(), 64);
    // The app's own migration table is untouched; the kernel tracks itself separately.
    let app: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sqlite_master WHERE name = '_sqlx_migrations'")
            .fetch_one(tk.pool())
            .await
            .unwrap();
    assert_eq!(app, 0);
    let kernel: i64 = sqlx::query_scalar("SELECT count(*) FROM kernel_schema_migrations")
        .fetch_one(tk.pool())
        .await
        .unwrap();
    assert_eq!(
        kernel, 3,
        "0001_kernel_init, 0002_table_owner, 0003_migration_down"
    );

    // A changed migration is refused.
    let mut changed = migrations();
    changed[1].sql = "ALTER TABLE p_acme_notes__note ADD COLUMN other TEXT;".into();
    assert!(matches!(
        KernelError::of(&db.migrate(&changed).await.unwrap_err()),
        Some(KernelError::Conflict(_))
    ));
    // Out of order is refused before anything runs.
    let bad = vec![
        Migration::new(3, "a", "SELECT 1"),
        Migration::new(3, "b", "SELECT 1"),
    ];
    assert!(db.migrate(&bad).await.is_err());
    assert_eq!(
        db.tables().await.unwrap(),
        vec!["p_acme_notes__note".to_string()]
    );
}

#[tokio::test]
async fn a_failing_migration_rolls_back() {
    let (tk, ctx) = ctx_for("acme.notes").await;
    let db = ctx.db();
    let ms = vec![Migration::new(
        1,
        "half",
        "CREATE TABLE p_acme_notes__a (id INTEGER); INSERT INTO p_acme_notes__missing VALUES (1);",
    )];
    assert!(db.migrate(&ms).await.is_err());
    assert!(
        db.tables().await.unwrap().is_empty(),
        "the CREATE was rolled back"
    );
    let recorded: i64 = sqlx::query_scalar("SELECT count(*) FROM kernel_plugin_migrations")
        .fetch_one(tk.pool())
        .await
        .unwrap();
    assert_eq!(recorded, 0);
}

#[tokio::test]
async fn queries_bind_and_return_json() {
    let (_tk, ctx) = ctx_for("acme.notes").await;
    let db = ctx.db();
    db.migrate(&migrations()).await.unwrap();
    let n = db
        .execute(
            "INSERT INTO p_acme_notes__note (body, ts, tag) VALUES (?, ?, ?)",
            &[json!("calm day"), json!(5), Value::Null],
        )
        .await
        .unwrap();
    assert_eq!(n, 1);
    db.execute(
        "INSERT INTO p_acme_notes__note (body, ts, tag) VALUES (?, ?, ?)",
        &[json!("fomo"), json!(7.5), json!("x")],
    )
    .await
    .unwrap();
    let rows = db
        .fetch_all(
            "SELECT id, body, ts, tag FROM p_acme_notes__note ORDER BY id",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        Value::Object(rows[0].clone()),
        json!({"id": 1, "body": "calm day", "ts": 5, "tag": null})
    );
    assert_eq!(rows[1]["ts"], json!(7.5));
    let one = db
        .fetch_optional(
            "SELECT body FROM p_acme_notes__note WHERE id = ?",
            &[json!(2)],
        )
        .await
        .unwrap();
    assert_eq!(one.unwrap()["body"], "fomo");
    assert!(db
        .fetch_optional("SELECT body FROM p_acme_notes__note WHERE id = 99", &[])
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn sql_outside_the_namespace_is_refused_and_audited() {
    let (tk, ctx) = ctx_for("acme.notes").await;
    let db = ctx.db();
    sqlx::query("CREATE TABLE trades (id INTEGER, api_key TEXT)")
        .execute(tk.pool())
        .await
        .unwrap();
    for sql in [
        "SELECT * FROM trades",
        "SELECT * FROM kernel_kv",
        "DELETE FROM kernel_audit",
        "PRAGMA table_info(trades)",
        "ATTACH DATABASE 'x.db' AS x",
        "SELECT 1; SELECT 2",
        "CREATE TABLE p_acme_notes2__x (id INTEGER)",
    ] {
        let e = db.execute(sql, &[]).await.unwrap_err();
        assert!(
            matches!(KernelError::of(&e), Some(KernelError::SqlRejected(_))),
            "{sql}: {e}"
        );
    }
    let e = db
        .migrate(&[Migration::new(
            1,
            "x",
            "CREATE TABLE p_acme_notes__a (id INTEGER); DROP TABLE trades;",
        )])
        .await;
    assert!(e.is_err());
    let still: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_master WHERE name = 'trades'")
        .fetch_one(tk.pool())
        .await
        .unwrap();
    assert_eq!(still, 1);
    let log = tk.audit_log(Some("acme.notes"), 50).await.unwrap();
    assert!(log
        .iter()
        .any(|e| !e.ok && e.permission == "sql:p_acme_notes__"));
}

#[tokio::test]
async fn plugins_cannot_read_each_other() {
    let a = Arc::new(Mutex::new(None));
    let b = Arc::new(Mutex::new(None));
    let tk = test_kernel()
        .plugin(holder("acme.a", a.clone()))
        .plugin(holder("acme.b", b.clone()))
        .start()
        .await
        .unwrap();
    tk.enable("acme.a").await.unwrap();
    tk.enable("acme.b").await.unwrap();
    let (a, b) = (
        a.lock().unwrap().clone().unwrap(),
        b.lock().unwrap().clone().unwrap(),
    );
    a.db()
        .migrate(&[Migration::new(1, "t", "CREATE TABLE p_acme_a__t (v TEXT)")])
        .await
        .unwrap();
    a.kv().set("k", "a's").await.unwrap();
    assert!(b
        .db()
        .fetch_all("SELECT * FROM p_acme_a__t", &[])
        .await
        .is_err());
    assert_eq!(b.kv().get::<String>("k").await.unwrap(), None);
    assert_eq!(
        a.kv().get::<String>("k").await.unwrap().as_deref(),
        Some("a's")
    );
}

#[tokio::test]
async fn kv_round_trip_and_limits() {
    let (_tk, ctx) = ctx_for("acme.kv").await;
    let kv = ctx.kv();
    kv.set("a/1", &json!({"x": 1})).await.unwrap();
    kv.set("a/2", &[1, 2, 3]).await.unwrap();
    kv.set("b", "text").await.unwrap();
    assert_eq!(kv.get::<Value>("a/1").await.unwrap(), Some(json!({"x": 1})));
    assert_eq!(
        kv.get::<Vec<i32>>("a/2").await.unwrap(),
        Some(vec![1, 2, 3])
    );
    assert_eq!(kv.keys("a/").await.unwrap(), vec!["a/1", "a/2"]);
    assert_eq!(kv.keys("").await.unwrap().len(), 3);
    kv.set("b", "new").await.unwrap();
    assert_eq!(kv.get::<String>("b").await.unwrap().as_deref(), Some("new"));
    assert!(kv.delete("b").await.unwrap());
    assert!(!kv.delete("b").await.unwrap());
    assert!(kv.set("", &1).await.is_err());
    assert!(kv.set(&"k".repeat(257), &1).await.is_err());
    let big = "x".repeat(1 << 20);
    assert!(kv.set("big", &big).await.is_err());
}

#[tokio::test]
async fn purge_needs_a_stopped_plugin_and_drops_only_its_tables() {
    let slot = Arc::new(Mutex::new(None));
    let tk = test_kernel()
        .plugin(holder("acme.p", slot.clone()))
        .plugin(holder("acme.pp", Arc::new(Mutex::new(None))))
        .start()
        .await
        .unwrap();
    tk.enable("acme.p").await.unwrap();
    let ctx = slot.lock().unwrap().clone().unwrap();
    ctx.db()
        .migrate(&[Migration::new(
            1,
            "t",
            "CREATE TABLE p_acme_p__t (v TEXT); CREATE VIEW p_acme_p__v AS SELECT v FROM p_acme_p__t;",
        )])
        .await
        .unwrap();
    sqlx::query("CREATE TABLE p_acme_pp__t (v TEXT)")
        .execute(tk.pool())
        .await
        .unwrap();
    assert!(tk.purge_data("acme.p").await.is_err(), "running");
    tk.disable("acme.p").await.unwrap();
    let mut dropped = tk.purge_data("acme.p").await.unwrap();
    dropped.sort();
    assert_eq!(dropped, vec!["p_acme_p__t", "p_acme_p__v"]);
    let left: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE name LIKE 'p\\_%' ESCAPE '\\'")
            .fetch_all(tk.pool())
            .await
            .unwrap();
    assert_eq!(left, vec!["p_acme_pp__t"]);
    let migs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM kernel_plugin_migrations WHERE plugin = 'acme.p'")
            .fetch_one(tk.pool())
            .await
            .unwrap();
    assert_eq!(migs, 0);
}

/// Down scripts: kept with the applied migration, run newest first under the plugin's namespace, all or
/// nothing; an irreversible migration blocks the revert and changes nothing.
#[tokio::test]
async fn down_migrations_revert_a_newer_version() {
    let (tk, ctx) = ctx_for("acme.notes").await;
    let db = ctx.db();
    let v2 = vec![
        migrations()[0].clone(),
        Migration::new(
            2,
            "tags",
            "ALTER TABLE p_acme_notes__note ADD COLUMN tag TEXT;",
        )
        .with_down("ALTER TABLE p_acme_notes__note DROP COLUMN tag;"),
        Migration::new(
            3,
            "extra",
            "CREATE TABLE p_acme_notes__extra (k TEXT PRIMARY KEY, v TEXT);",
        )
        .with_down("DROP TABLE p_acme_notes__extra;"),
    ];
    assert_eq!(db.migrate(&v2).await.unwrap(), 3);
    db.execute(
        "INSERT INTO p_acme_notes__note (body, tag) VALUES ('x', 't')",
        &[],
    )
    .await
    .unwrap();
    let applied = tk.applied_migrations("acme.notes").await.unwrap();
    assert_eq!(
        applied
            .iter()
            .map(|m| (m.version, m.reversible))
            .collect::<Vec<_>>(),
        vec![(1, false), (2, true), (3, true)]
    );
    // Not while it runs.
    assert!(tk.revert_migrations("acme.notes", 1).await.is_err());
    tk.disable("acme.notes").await.unwrap();
    // Version 1 has no down script: reverting it is refused, and nothing changes.
    let e = tk.revert_migrations("acme.notes", 0).await.unwrap_err();
    assert!(
        matches!(KernelError::of(&e), Some(KernelError::Conflict(_))),
        "{e}"
    );
    assert_eq!(tk.applied_migrations("acme.notes").await.unwrap().len(), 3);
    assert_eq!(
        tk.revert_migrations("acme.notes", 1).await.unwrap(),
        vec![3, 2]
    );
    let left: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'p_acme_notes__%' ORDER BY name",
    )
    .fetch_all(tk.pool())
    .await
    .unwrap();
    assert_eq!(left, vec!["p_acme_notes__note".to_string()]);
    let cols: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('p_acme_notes__note')")
            .fetch_all(tk.pool())
            .await
            .unwrap();
    assert!(!cols.contains(&"tag".to_string()), "{cols:?}");
    assert_eq!(tk.applied_migrations("acme.notes").await.unwrap().len(), 1);
    // The older version starts on the reverted schema; upgrading again re-applies the newer migrations.
    tk.enable("acme.notes").await.unwrap();
}

/// A down script is held to the same namespace as its migration, and file names pair up.
#[tokio::test]
async fn down_scripts_are_checked_and_paired() {
    let (tk, ctx) = ctx_for("acme.notes").await;
    let bad = vec![
        Migration::new(1, "init", "CREATE TABLE p_acme_notes__t (v TEXT);")
            .with_down("DROP TABLE kernel_kv;"),
    ];
    assert!(ctx.db().migrate(&bad).await.is_err());
    assert!(tk
        .applied_migrations("acme.notes")
        .await
        .unwrap()
        .is_empty());
    let ms = Migration::from_files([
        ("0001_init.sql", "A".to_string()),
        ("0001_init.down.sql", "B".to_string()),
        ("0002_more.sql", "C".to_string()),
        ("README.md", "x".to_string()),
    ])
    .unwrap();
    assert_eq!(ms.len(), 2);
    assert_eq!(ms[0].down.as_deref(), Some("B"));
    assert_eq!(ms[1].down, None);
    assert!(Migration::from_files([("0003_x.down.sql", "B".to_string())]).is_err());
    assert!(Migration::from_files([
        ("0001_a.sql", "A".to_string()),
        ("0001_b.down.sql", "B".to_string())
    ])
    .is_err());
    assert!(Migration::from_files([
        ("0001_a.sql", "A".to_string()),
        ("0001_b.sql", "B".to_string())
    ])
    .is_err());
}
