//! Golden tests of the trading core: synthetic accounts on all five exchanges are fed through history sync,
//! round-trip building, the rules, the dashboard, the trial scorecard, the random-entry benchmark and the live
//! monitor, and every output is compared with the canonical JSON snapshots in tests/fixtures/golden/snapshots.
//!
//! Inputs: tests/fixtures/golden/input (made-up data; no real account, no real key).
//! Run: `cargo test -p sealpilot golden`. Re-record after an intended change: `GOLDEN_UPDATE=1 cargo test -p sealpilot golden`.
//! The only file that calls the app is `adapter.rs`; see docs/rfc/notes/golden-trading.md.

mod adapter;
mod canon;
mod mock;

use crate::AppState;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

/// The fixed clock: `crate::now_ms()` reads it on this thread while it is set.
pub mod clock {
    use std::cell::Cell;
    thread_local! {
        static NOW: Cell<Option<i64>> = const { Cell::new(None) };
    }
    pub fn now() -> Option<i64> {
        NOW.with(Cell::get)
    }
    pub fn set(ms: i64) {
        NOW.with(|c| c.set(Some(ms)));
    }
    pub fn clear() {
        NOW.with(|c| c.set(None));
    }
}

pub struct Harness {
    pub app: axum::Router,
    pub state: Arc<AppState>,
    pub cookie: Option<String>,
    pub mock: mock::Shared,
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/golden")
}

fn read_json(rel: &str) -> Value {
    let p = root().join(rel);
    let t = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&t).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// The outputs of one run, by snapshot name (a path under snapshots/, without .json).
#[derive(Default)]
struct Outputs(BTreeMap<String, Value>);

impl Outputs {
    fn put(&mut self, name: impl Into<String>, v: Value) {
        let name = name.into();
        assert!(self.0.insert(name.clone(), v).is_none(), "{name} twice");
    }
}

fn delivered_since(h: &Harness, from: &mut usize) -> Value {
    let m = h.mock.lock().unwrap();
    let v = json!(m.delivered[*from..]);
    *from = m.delivered.len();
    v
}

async fn run() -> Outputs {
    let mut out = Outputs::default();
    let scenario = read_json("input/scenario.json");
    let live = read_json("input/live.json");
    let clock_at = |k: &str| scenario["clock"][k].as_i64().unwrap();

    // The exchanges.
    let mock: mock::Shared = Default::default();
    let mut ids: Vec<(i64, String, String)> = Vec::new();
    {
        let mut m = mock.lock().unwrap();
        m.public = read_json("input/public.json");
        for (n, f) in scenario["accounts"].as_array().unwrap().iter().enumerate() {
            let a = read_json(&format!("input/accounts/{}", f.as_str().unwrap()));
            m.accounts.push(mock::Account {
                venue: a["venue"].as_str().unwrap().into(),
                auth: a["auth"].as_str().unwrap().into(),
                objects: a["objects"].as_object().cloned().unwrap_or_default(),
                tables: serde_json::from_value(a["tables"].clone()).unwrap(),
            });
            ids.push((
                n as i64 + 1,
                a["add"]["label"].as_str().unwrap().into(),
                a["venue"].as_str().unwrap().into(),
            ));
        }
    }
    let mock_url = mock::serve(mock.clone()).await;

    // The app, set up as a new user does.
    clock::set(clock_at("setup"));
    let dir = tempfile::tempdir().unwrap();
    let state = adapter::start(dir.path(), &mock_url).await;
    let mut h = Harness {
        app: adapter::router(&state),
        state,
        cookie: None,
        mock: mock.clone(),
    };
    h.cookie = Some(adapter::login(&h).await);
    adapter::add_channel(&h, &format!("{mock_url}/notify/discord")).await;
    out.put(
        "setup/rules",
        adapter::put_rules(&h, &scenario["rules"]).await,
    );

    // Accounts and their first history sync.
    clock::set(clock_at("sync"));
    let mut added = Vec::new();
    for f in scenario["accounts"].as_array().unwrap() {
        let a = read_json(&format!("input/accounts/{}", f.as_str().unwrap()));
        added.push(adapter::add_account(&h, &a["add"]).await);
    }
    adapter::wait_syncs(&h).await;
    out.put("setup/accounts-added", json!(added));
    out.put("setup/accounts", adapter::get(&h, "/api/accounts").await);
    for (id, _, venue) in &ids {
        out.put(
            format!("history/{id}-{venue}"),
            adapter::history(&h, *id).await,
        );
    }

    // History files imported by hand.
    for imp in scenario["imports"].as_array().unwrap() {
        let account = imp["account"].as_i64().unwrap();
        let files: Vec<(String, Vec<u8>)> = imp["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                let rel = f.as_str().unwrap();
                let name = rel.rsplit('/').next().unwrap().to_string();
                (name, std::fs::read(root().join("input").join(rel)).unwrap())
            })
            .collect();
        out.put(
            format!("import/{account}"),
            json!({
                "response": adapter::import_files(&h, account, &files).await,
                "history": adapter::history(&h, account).await,
            }),
        );
    }

    // The journal views.
    for d in scenario["views"].as_array().unwrap() {
        out.put(
            format!("views/{}", d["name"].as_str().unwrap()),
            adapter::get(&h, d["uri"].as_str().unwrap()).await,
        );
    }
    for tz in [0, 480] {
        out.put(
            format!("views/groups-tz{tz}"),
            adapter::groups(&h, tz).await,
        );
    }
    let mut fills = serde_json::Map::new();
    for (a, key) in adapter::trip_keys(&h).await {
        let uri = format!(
            "/api/trade/fills?account={a}&key={}&tz=480",
            url::form_urlencoded::byte_serialize(key.as_bytes()).collect::<String>()
        );
        fills.insert(
            format!("{a}|{key}"),
            adapter::get(&h, &uri).await["fills"].clone(),
        );
    }
    out.put("views/trade-fills", Value::Object(fills));

    // The trial period and the random-entry benchmark.
    let trial = adapter::create_trial(&h, &scenario["trial"]).await;
    let trial_id = trial["body"]["trial"]["id"].as_i64().unwrap();
    out.put("trial/created", trial);
    out.put("trial/before-bench", adapter::get(&h, "/api/trial").await);
    for (n, at) in scenario["clock"]["bench"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        clock::set(at.as_i64().unwrap());
        adapter::bench_pass(&h).await;
        out.put(
            format!("trial/bench-{}", n + 1),
            adapter::bench_rows(&h).await,
        );
    }
    out.put("trial/after-bench", adapter::get(&h, "/api/trial").await);

    // The live monitor on a scripted day.
    out.put(
        "live/custom-rule",
        adapter::add_custom_rule(&h, scenario["custom_rule"].as_str().unwrap()).await,
    );
    let mut alert_id = 0;
    let mut sent = h.mock.lock().unwrap().delivered.len();
    for (n, step) in live["steps"].as_array().unwrap().iter().enumerate() {
        clock::set(step["clock"].as_i64().unwrap());
        let mut rec = serde_json::Map::new();
        rec.insert("step".into(), step["name"].clone());
        rec.insert("clock".into(), step["clock"].clone());
        if let Some(r) = step.get("rules") {
            rec.insert("rules".into(), adapter::put_rules(&h, r).await);
        }
        if let Some(changes) = step.get("accounts").and_then(Value::as_object) {
            let mut m = h.mock.lock().unwrap();
            for (id, change) in changes {
                let i: usize = id.parse().unwrap();
                mock::apply(&mut m.accounts[i - 1], change);
            }
        }
        let mut events = Vec::new();
        for s in step["stream"].as_array().into_iter().flatten() {
            let account = s["account"].as_i64().unwrap();
            let (_, label, venue) = &ids[account as usize - 1];
            events.push(adapter::stream_message(&h, account, label, venue, &s["raw"]).await);
        }
        rec.insert("stream".into(), json!(events));
        if step["check"].as_bool().unwrap_or(true) {
            rec.insert("check_error".into(), adapter::monitor_check(&h).await);
            adapter::wait_syncs(&h).await;
        }
        let (st, last) = adapter::monitor_state(&h, alert_id).await;
        alert_id = last;
        for (k, v) in st.as_object().unwrap() {
            rec.insert(k.clone(), v.clone());
        }
        rec.insert("live".into(), adapter::get(&h, "/api/live").await);
        for uri in step["api"].as_array().into_iter().flatten() {
            let uri = uri.as_str().unwrap();
            rec.insert(uri.into(), adapter::get(&h, uri).await);
        }
        rec.insert("delivered".into(), delivered_since(&h, &mut sent));
        out.put(
            format!("live/step-{:02}-{}", n + 1, step["name"].as_str().unwrap()),
            Value::Object(rec),
        );
    }

    // After the day: what the resyncs changed, the alert list, and the trial's final card.
    for (id, _, venue) in &ids {
        out.put(
            format!("after/history-{id}-{venue}"),
            adapter::history(&h, *id).await,
        );
    }
    out.put(
        "after/trips-tz480",
        adapter::get(&h, "/api/trips?tz=480").await,
    );
    out.put(
        "after/dashboard-tz480",
        adapter::get(&h, "/api/dashboard?tz=480").await,
    );
    out.put("after/alerts", adapter::get(&h, "/api/alerts").await);
    clock::set(clock_at("end"));
    out.put("after/trial-ended", adapter::end_trial(&h, trial_id).await);
    out.put("after/trial-list", adapter::get(&h, "/api/trial").await);
    out.put("after/delivered-rest", delivered_since(&h, &mut sent));
    out.put(
        "after/mock-unmatched",
        json!(h.mock.lock().unwrap().unmatched.clone()),
    );
    clock::clear();
    out
}

#[tokio::test]
async fn golden_trading_core() {
    let out = run().await;
    let dir = root().join("snapshots");
    if std::env::var("GOLDEN_UPDATE").is_ok_and(|v| v == "1") {
        let _ = std::fs::remove_dir_all(&dir);
        for (name, v) in &out.0 {
            let p = dir.join(format!("{name}.json"));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, canon::to_text(v)).unwrap();
        }
        eprintln!(
            "golden: wrote {} snapshots to {}",
            out.0.len(),
            dir.display()
        );
        return;
    }
    let mut problems = Vec::new();
    let mut expected_names = Vec::new();
    for e in walkdir(&dir) {
        let rel = e
            .strip_prefix(&dir)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        expected_names.push(rel.trim_end_matches(".json").to_string());
    }
    for name in &expected_names {
        if !out.0.contains_key(name) {
            problems.push(format!(
                "{name}: snapshot exists but the run produced nothing"
            ));
        }
    }
    for (name, v) in &out.0 {
        let p = dir.join(format!("{name}.json"));
        let Ok(text) = std::fs::read_to_string(&p) else {
            problems.push(format!("{name}: no snapshot (record with GOLDEN_UPDATE=1)"));
            continue;
        };
        let expected: Value = serde_json::from_str(&text).unwrap();
        let actual = canon::canon(v);
        if expected != actual {
            let d = canon::diff(&expected, &actual, 25);
            problems.push(format!("{name}:\n    {}", d.join("\n    ")));
        }
    }
    assert!(
        problems.is_empty(),
        "golden outputs differ from tests/fixtures/golden/snapshots ({} files):\n{}\n\nIf the change is intended, re-record with GOLDEN_UPDATE=1 and review the diff.",
        problems.len(),
        problems.join("\n")
    );
}

fn walkdir(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walkdir(&p));
        } else if p.extension().is_some_and(|x| x == "json") {
            out.push(p);
        }
    }
    out.sort();
    out
}
