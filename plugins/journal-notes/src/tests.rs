use super::*;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use sealpilot_kernel::testing::{eventually, manifest_toml, test_kernel, FnPlugin, TestKernel};
use sealpilot_kernel::{AccountInfo, AccountStore, JournalStatus, PluginState};
use std::sync::Mutex;
use std::time::Duration;
use tower::ServiceExt;

struct Accounts;

#[async_trait]
impl AccountStore for Accounts {
    async fn accounts(&self) -> Result<Vec<AccountInfo>> {
        Ok([1, 2]
            .into_iter()
            .map(|id| AccountInfo {
                id,
                exchange: "okx".into(),
                kind: "okx".into(),
                label: format!("MY-LABEL-{id}"),
            })
            .collect())
    }
}

/// The app's tables as migrations 0001, 0009 and 0011 left them.
const TABLES: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    "CREATE TABLE accounts (id INTEGER PRIMARY KEY, label TEXT NOT NULL)",
    "INSERT INTO accounts (id, label) VALUES (1, 'MY-LABEL-1'), (2, 'MY-LABEL-2')",
    "CREATE TABLE trip_notes (account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE, trip_key TEXT NOT NULL, note TEXT NOT NULL DEFAULT '', \
     tags TEXT NOT NULL DEFAULT '[]', plan INTEGER, updated_at INTEGER NOT NULL, stop REAL, PRIMARY KEY (account_id, trip_key))",
    "CREATE TABLE position_plans (account_id INTEGER NOT NULL, inst TEXT NOT NULL, base TEXT NOT NULL, dir TEXT NOT NULL, \
     opened_ms INTEGER NOT NULL, reason TEXT NOT NULL DEFAULT '', stop REAL, target REAL, updated_at INTEGER NOT NULL, \
     PRIMARY KEY (account_id, base, dir, opened_ms))",
];

fn holder(id: &str, extra: &str, slot: Arc<Mutex<Option<Ctx>>>) -> Box<dyn Plugin> {
    FnPlugin::new(&manifest_toml(id, extra), move |ctx, _| {
        let slot = slot.clone();
        Box::pin(async move {
            *slot.lock().unwrap() = Some(ctx);
            Ok(())
        })
    })
}

/// The plugin, an AI-like reader of the journal, and a plugin with no journal grants.
async fn kernel(
    reader: Arc<Mutex<Option<Ctx>>>,
    other: Arc<Mutex<Option<Ctx>>>,
    heard: Arc<Mutex<Vec<NoteSaved>>>,
) -> TestKernel {
    let listener = FnPlugin::new(
        &manifest_toml(
            "ai.listen",
            "[permissions]\nread = [\"trades\", \"notes\"]\n[events]\nlisten = [\"note.saved@1\"]",
        ),
        move |ctx, _| {
            let heard = heard.clone();
            Box::pin(async move {
                ctx.on::<NoteSaved>(move |_, ev| {
                    heard.lock().unwrap().push((*ev).clone());
                    Box::pin(async {})
                })?;
                Ok(())
            })
        },
    );
    let tk = test_kernel()
        .autostart(false)
        .plugin(plugin())
        .plugin(holder(
            "ai.reader",
            "[permissions]\nread = [\"trades\", \"notes\", \"tags\"]\n[inject]\noptional = [\"notes\"]",
            reader,
        ))
        .plugin(holder("acme.other", "[permissions]\nread = [\"trades\"]", other))
        .plugin(listener)
        .accounts(Arc::new(Accounts))
        .labels(&["MY-LABEL-1", "MY-LABEL-2"])
        .start()
        .await
        .unwrap();
    for t in TABLES {
        sqlx::query(*t).execute(tk.pool()).await.unwrap();
    }
    for id in [ID, "ai.reader", "acme.other", "ai.listen"] {
        tk.enable(id).await.unwrap();
    }
    tk.settle().await;
    assert_eq!(tk.state_of(ID), Some(PluginState::Active));
    tk
}

async fn call(app: &axum::Router, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let st = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn p(path: &str) -> String {
    format!("/api/p/{ID}{path}")
}

#[tokio::test]
async fn notes_tags_and_rename() {
    let (r, o) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)));
    let heard = Arc::new(Mutex::new(Vec::new()));
    let tk = kernel(r, o, heard.clone()).await;
    let app = tk.router();
    let note =
        json!({"account_id": 9, "key": "t1", "note": "chased", "tags": ["fomo"], "plan": false});
    let (st, _) = call(&app, "PUT", &p("/notes"), note).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "no such account");
    let note = json!({"account_id": 1, "key": "t1", "note": "chased  ", "tags": ["#fomo", "fomo"], "plan": false});
    let (st, v) = call(&app, "PUT", &p("/notes"), note).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        (v["plan"].clone(), v["tags"].clone(), v["note"].clone()),
        (json!(false), json!(["fomo"]), json!("chased"))
    );
    assert!(
        eventually(Duration::from_secs(2), || heard.lock().unwrap().len() == 1).await,
        "note.saved@1 reaches a listener with read:notes"
    );
    let (_, v) = call(
        &app,
        "PUT",
        &p("/tags"),
        json!({"tags": ["my  setup", "my setup", "other"], "hidden_presets": []}),
    )
    .await;
    assert_eq!(v["tags"], json!(["my setup", "other"]));
    call(
        &app,
        "PUT",
        &p("/notes"),
        json!({"account_id": 1, "key": "t2", "tags": ["my setup", "fomo"]}),
    )
    .await;
    let (st, _) = call(
        &app,
        "POST",
        &p("/tags/rename"),
        json!({"from": "my setup", "to": "other"}),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = call(
        &app,
        "POST",
        &p("/tags/rename"),
        json!({"from": "nope", "to": "x"}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, v) = call(
        &app,
        "POST",
        &p("/tags/rename"),
        json!({"from": "my setup", "to": "range fade"}),
    )
    .await;
    assert_eq!(
        (st, &v["tags"]),
        (StatusCode::OK, &json!(["range fade", "other"]))
    );
    let (_, v) = call(&app, "GET", &p("/notes"), json!({})).await;
    let t2 = v
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["key"] == "t2")
        .unwrap();
    assert_eq!(t2["tags"], json!(["range fade", "fomo"]));
    // A stop alone keeps a note; a stop at or below zero is refused; clearing everything removes it.
    let (st, _) = call(
        &app,
        "PUT",
        &p("/notes"),
        json!({"account_id": 1, "key": "t3", "stop": -1.0}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (_, v) = call(
        &app,
        "PUT",
        &p("/notes"),
        json!({"account_id": 1, "key": "t3", "stop": 95.5}),
    )
    .await;
    assert_eq!(v["stop"], 95.5);
    call(
        &app,
        "PUT",
        &p("/notes"),
        json!({"account_id": 1, "key": "t1", "note": " "}),
    )
    .await;
    let (_, v) = call(&app, "GET", &p("/notes"), json!({})).await;
    assert_eq!(v.as_array().unwrap().len(), 2, "t1 cleared; t2 and t3 stay");
    let (st, v) = call(&app, "GET", &p("/tags"), json!({})).await;
    assert_eq!(
        (st, v["tags"].clone()),
        (StatusCode::OK, json!(["range fade", "other"]))
    );
}

#[tokio::test]
async fn hot_toggle_keeps_the_data_and_the_facade_follows() {
    let (r, o) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)));
    let tk = kernel(r.clone(), o, Arc::new(Mutex::new(Vec::new()))).await;
    let app = tk.router();
    let (st, _) = call(
        &app,
        "PUT",
        &p("/notes"),
        json!({"account_id": 1, "key": "k1", "note": "MY-LABEL-1 chased the move", "tags": ["chase"], "plan": false, "stop": 90.0}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    call(
        &app,
        "PUT",
        &p("/notes"),
        json!({"account_id": 2, "key": "k2", "note": "fine"}),
    )
    .await;
    let reader = r.lock().unwrap().clone().unwrap();

    // The AI-style reader sees the notes through the plugin's service, labels masked.
    let j = reader.journal();
    assert_eq!(
        j.status(),
        JournalStatus {
            notes: true,
            plans: false
        }
    );
    let notes = j.notes().await.unwrap();
    assert_eq!(notes.len(), 2);
    let k1 = notes.iter().find(|n| n.key == "k1").unwrap();
    assert_eq!(k1.text, "[account] chased the move");
    assert_eq!(k1.tags, vec!["chase".to_string()]);
    assert_eq!(k1.stop, Some(90.0));
    assert!(!format!("{notes:?}").contains("MY-LABEL"));
    assert!(
        reader.get::<dyn NoteStore>().is_none(),
        "the raw service is the facade's only"
    );
    // The stop question gets the note's stop.
    let q = TradeStopPrice {
        account: 1,
        key: "k1".into(),
        opened_ms: 0,
        base: None,
        dir: None,
    };
    assert_eq!(tk.ask(q.clone()).await.unwrap(), Some(90.0));

    // Off: no routes, no service, the facade is empty and says so; the rows stay where they were.
    tk.disable(ID).await.unwrap();
    let (st, _) = call(&app, "GET", &p("/notes"), json!({})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(tk.service::<dyn NoteStore>().is_none());
    let j = reader.journal();
    assert_eq!(
        j.status(),
        JournalStatus {
            notes: false,
            plans: false
        }
    );
    assert!(j.notes().await.unwrap().is_empty());
    assert_eq!(tk.ask(q.clone()).await.unwrap(), None);
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM trip_notes")
        .fetch_one(tk.pool())
        .await
        .unwrap();
    assert_eq!(n, 2, "turning the plugin off keeps the notes");

    // On again: the same notes, nothing re-entered.
    tk.enable(ID).await.unwrap();
    tk.settle().await;
    let (st, v) = call(&app, "GET", &p("/notes"), json!({})).await;
    assert_eq!((st, v.as_array().map(Vec::len)), (StatusCode::OK, Some(2)));
    assert_eq!(reader.journal().notes().await.unwrap().len(), 2);
    assert_eq!(tk.ask(q).await.unwrap(), Some(90.0));
}

#[tokio::test]
async fn other_plugins_cannot_reach_the_notes() {
    let (r, o) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)));
    let tk = kernel(r, o.clone(), Arc::new(Mutex::new(Vec::new()))).await;
    sqlx::query("INSERT INTO trip_notes (account_id, trip_key, note, updated_at) VALUES (1, 'k', 'secret words', 0)")
        .execute(tk.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO settings (key, value) VALUES ('journal_tags', '{\"tags\":[\"x\"]}')")
        .execute(tk.pool())
        .await
        .unwrap();
    let other = o.lock().unwrap().clone().unwrap();
    // No read:notes: the facade refuses.
    assert!(other.journal().notes().await.is_err());
    // Its SQL cannot name the adopted table, nor the settings table.
    assert!(other
        .db()
        .fetch_all("SELECT note FROM trip_notes", &[])
        .await
        .is_err());
    assert!(other
        .db()
        .execute("DELETE FROM trip_notes", &[])
        .await
        .is_err());
    assert!(other
        .db()
        .fetch_all("SELECT value FROM settings", &[])
        .await
        .is_err());
    // The tag row is journal.notes's alone.
    assert!(other.legacy_setting("journal_tags").is_err());
    // Nor can it hear note.saved@1 (needs read:notes) or take the raw service.
    assert!(other.get::<dyn NoteStore>().is_none());
    // A plugin that adopted the other journal table (as journal.plans does) cannot reach this one.
    let probe_slot = Arc::new(Mutex::new(None));
    let probe = holder(
        "journal.probe",
        "[storage]\nadopt = [\"position_plans\"]",
        probe_slot.clone(),
    );
    let tk3 = test_kernel()
        .autostart(false)
        .plugin(probe)
        .start()
        .await
        .unwrap();
    for t in TABLES {
        sqlx::query(*t).execute(tk3.pool()).await.unwrap();
    }
    tk3.enable("journal.probe").await.unwrap();
    let probe = probe_slot.lock().unwrap().clone().unwrap();
    assert!(probe
        .db()
        .fetch_all("SELECT * FROM position_plans", &[])
        .await
        .is_ok());
    assert!(probe
        .db()
        .fetch_all("SELECT note FROM trip_notes", &[])
        .await
        .is_err());
    // A listener without read:notes is refused at apply.
    let deaf = FnPlugin::new(
        &manifest_toml(
            "acme.deaf",
            "[permissions]\nread = [\"trades\"]\n[events]\nlisten = [\"note.saved@1\"]",
        ),
        |ctx, _| Box::pin(async move { ctx.on::<NoteSaved>(|_, _| Box::pin(async {})) }),
    );
    let tk2 = test_kernel().plugin(deaf).start().await.unwrap();
    tk2.settle().await;
    let st = tk2.state_of("acme.deaf");
    assert!(!matches!(st, Some(PluginState::Active)), "{st:?}");
}
