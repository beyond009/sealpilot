//! End-to-end tests of the plugin kernel inside the app: the manager API, the event stream, plugin hooks, iPhone
//! Health through the plugin, developer-mode WASM plugins and the page CSP. Everything goes through the real app
//! router on a temp database.

use super::*;
use http_body_util::BodyExt;
use sealpilot_kernel::events::{Dir, TradeClosed, Trip};
use std::path::Path;
use std::time::Duration;

async fn login(app: &Router) -> String {
    let (_, _, cookie) = call(
        app,
        "POST",
        "/api/setup",
        json!({"setup_token": "tok", "password": "long enough pw"}),
        None,
    )
    .await;
    cookie.unwrap()
}

/// POST with a raw body and optional extra header.
async fn post_raw(
    app: &Router,
    uri: &str,
    body: impl Into<Body>,
    header: Option<(&str, &str)>,
) -> (StatusCode, Value) {
    let mut r = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some((k, v)) = header {
        r = r.header(k, v);
    }
    let res = app
        .clone()
        .oneshot(r.body(body.into()).unwrap())
        .await
        .unwrap();
    let st = res.status();
    let b = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    (st, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

fn plugin<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .unwrap_or_else(|| panic!("{id} not in {v}"))
}

const HEALTH: &str = "health.ios-shortcut";

#[tokio::test]
async fn plugins_api_enable_disable_and_config() {
    let (app, _, _d) = app().await;
    let (st, _, _) = call(&app, "GET", "/api/kernel/plugins", json!({}), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let c = login(&app).await;

    let (st, v, _) = call(&app, "GET", "/api/kernel/plugins", json!({}), Some(&c)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let h = plugin(&v, HEALTH);
    assert_eq!(h["trust"], "official");
    assert_eq!(h["enabled"], true, "default on, never configured");
    assert_eq!(h["status"]["state"], "active", "{h}");
    assert!(h["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["permission"] == "route:hook" && p["risk"].is_string()));
    assert_eq!(h["extensions"]["tables"], json!(["health_days"]));
    assert_eq!(h["hook"]["path"], "/hook/health.ios-shortcut/");
    assert_eq!(h["hook"]["token_set"], false);
    assert!(h["config_schema"]["properties"]["max_age_days"].is_object());
    assert!(v["services"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["kind"] == "health" && s["provider"] == HEALTH));

    // Configuration is checked against the schema.
    let uri = format!("/api/kernel/plugins/{HEALTH}/config");
    for bad in [
        json!({"max_age_days": 0}),
        json!({"max_age_days": "x"}),
        json!({"nope": true}),
    ] {
        let (st, v, _) = call(&app, "PUT", &uri, bad.clone(), Some(&c)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {v}");
        assert!(!v["details"].as_array().unwrap().is_empty(), "{v}");
    }
    let (st, v, _) = call(&app, "PUT", &uri, json!({"max_age_days": 7}), Some(&c)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["config"]["max_age_days"], 7);
    assert_eq!(v["status"]["state"], "active");
    let (st, _, _) = call(
        &app,
        "PUT",
        "/api/kernel/plugins/no.such/config",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Off and on again; the state is kept.
    let (st, v, _) = call(
        &app,
        "POST",
        &format!("/api/kernel/plugins/{HEALTH}/disable"),
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["enabled"], false);
    let (_, v, _) = call(&app, "GET", "/api/kernel/plugins", json!({}), Some(&c)).await;
    assert!(
        !v["services"].to_string().contains("\"health\""),
        "service withdrawn"
    );
    let (st, v, _) = call(
        &app,
        "POST",
        &format!("/api/kernel/plugins/{HEALTH}/enable"),
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["status"]["state"], "active");
    assert_eq!(v["config"]["max_age_days"], 7, "config kept");

    // Built-ins are turned off, not uninstalled.
    let (st, _, _) = call(
        &app,
        "POST",
        &format!("/api/kernel/plugins/{HEALTH}/uninstall"),
        json!({"purge_data": true}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, v, _) = call(
        &app,
        "GET",
        &format!("/api/kernel/audit?plugin={HEALTH}"),
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["entries"].is_array());
    let (st, v, _) = call(
        &app,
        "GET",
        "/api/kernel/client-plugins",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["services"].as_array().unwrap().contains(&json!("health")));
    let (_, v, _) = call(&app, "GET", "/api/kernel/dev-mode", json!({}), Some(&c)).await;
    assert_eq!(v["on"], false, "developer mode is off by default");
}

#[tokio::test]
async fn plugin_hook_checks_token_size_and_rate() {
    let (app, _, _d) = app().await;
    let c = login(&app).await;
    let uri = format!("/hook/{HEALTH}/");
    let (st, _) = post_raw(&app, &uri, "{}", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "no token set");
    let (st, v, _) = call(
        &app,
        "POST",
        &format!("/api/kernel/plugins/{HEALTH}/hook-token"),
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let token = v["token"].as_str().unwrap().to_string();
    let auth = format!("Bearer {token}");
    let (st, _) = post_raw(&app, &uri, "{}", Some(("authorization", "Bearer wrong"))).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    // The session cookie is no substitute for the token.
    let (st, _) = post_raw(&app, &uri, "{}", Some(("cookie", c.as_str()))).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = post_raw(
        &app,
        &uri,
        "x".repeat(70_000),
        Some(("authorization", auth.as_str())),
    )
    .await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    let (st, v) = post_raw(
        &app,
        &uri,
        json!({"steps": 1234}).to_string(),
        Some(("authorization", auth.as_str())),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // 30 sends an hour.
    let mut limited_at = None;
    for i in 0..40 {
        let (st, _) = post_raw(
            &app,
            &uri,
            json!({"steps": i}).to_string(),
            Some(("authorization", auth.as_str())),
        )
        .await;
        if st == StatusCode::TOO_MANY_REQUESTS {
            limited_at = Some(i);
            break;
        }
        assert_eq!(st, StatusCode::OK);
    }
    let n = limited_at.expect("rate limited");
    assert!((27..=30).contains(&n), "limited after {n} more sends");
    // Clearing the token closes the hook.
    let (st, _, _) = call(
        &app,
        "DELETE",
        &format!("/api/kernel/plugins/{HEALTH}/hook-token"),
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = post_raw(&app, &uri, "{}", Some(("authorization", auth.as_str()))).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn health_through_the_plugin_and_the_old_paths() {
    let (app, state, _d) = app().await;
    let c = login(&app).await;
    // The plugin's own path and token.
    let (_, v, _) = call(
        &app,
        "POST",
        &format!("/api/kernel/plugins/{HEALTH}/hook-token"),
        json!({}),
        Some(&c),
    )
    .await;
    let plugin_token = v["token"].as_str().unwrap().to_string();
    let (st, v) = post_raw(
        &app,
        &format!("/hook/{HEALTH}/?token={plugin_token}"),
        json!({"sleep": "7 hr 23 min", "hrv": "41 ms"}).to_string(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // The old paths, with the token from the iPhone Health page.
    let (_, v, _) = call(&app, "POST", "/api/health/token", json!({}), Some(&c)).await;
    let old = v["token"].as_str().unwrap().to_string();
    let (st, _) = post_raw(
        &app,
        "/hook/health",
        json!({"steps": 1}).to_string(),
        Some(("authorization", plugin_token.as_str())),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::UNAUTHORIZED,
        "the plugin token is not the old one"
    );
    let (st, v) = post_raw(
        &app,
        &format!("/hook/health/{old}"),
        json!({"steps": "8,412"}).to_string(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let bearer = format!("Bearer {old}");
    let (st, v) = post_raw(
        &app,
        "/hook/health",
        json!({"resting_hr": 58}).to_string(),
        Some(("authorization", bearer.as_str())),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (_, v, _) = call(&app, "GET", "/api/health/days", json!({}), Some(&c)).await;
    assert_eq!(v["days"].as_array().unwrap().len(), 1, "one row a day: {v}");
    let d = &v["days"][0];
    assert_eq!(
        (
            d["sleep_min"].clone(),
            d["hrv_ms"].clone(),
            d["steps"].clone(),
            d["resting_hr"].clone()
        ),
        (json!(443.0), json!(41.0), json!(8412.0), json!(58.0))
    );
    assert_eq!(v["last_parsed"]["resting_hr"], 58.0, "{v}");
    assert_eq!(v["plugin_on"], true);
    // The AI side reads through the plugin's service; the table is the app's own, adopted in place.
    let days = crate::plug::health::load(&state, 5).await.unwrap();
    assert_eq!(days.len(), 1);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM health_days")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    // Turned off: the old paths answer 503 and nothing is read.
    call(
        &app,
        "POST",
        &format!("/api/kernel/plugins/{HEALTH}/disable"),
        json!({}),
        Some(&c),
    )
    .await;
    let (st, _) = post_raw(
        &app,
        "/hook/health",
        json!({"steps": 2}).to_string(),
        Some(("authorization", bearer.as_str())),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    let (st, _) = post_raw(
        &app,
        &format!("/hook/{HEALTH}/?token={plugin_token}"),
        "{}",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(crate::plug::health::load(&state, 5)
        .await
        .unwrap()
        .is_empty());
}

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../wasm-host/tests/fixtures")
        .join(name)
}

/// A developer-mode plugin directory: `plugin.toml`, the component and a browser bundle.
fn dev_plugin(data: &Path, dir: &str, wasm: &str, manifest: &str) {
    let d = data.join("plugins/dev").join(dir);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::copy(fixture(wasm), d.join("plugin.wasm")).unwrap();
    std::fs::write(d.join("plugin.toml"), manifest).unwrap();
    std::fs::write(d.join("client.js"), "export default {id: 'x', apply() {}};").unwrap();
}

const STATS: &str = r#"
id = "acme.stats"
name = { zh = "交易统计", en = "Trade statistics" }
version = "0.1.0"
api = "1"
kind = "wasm"
world = "analyzer"
default = "off"

[permissions]
read = ["trades{accounts=[1]}"]
routes = ["api"]
ui = ["dashboard.card"]

[events]
listen = ["trade.closed@1"]

[client]
entry = "client.js"
remote = ["analyze"]
"#;

const HOSTILE: &str = r#"
id = "acme.hostile"
name = { en = "Hostile" }
version = "0.1.0"
api = "1"
kind = "wasm"
world = "analyzer"
default = "on"

[permissions]
routes = ["api"]
net = ["api.example.com"]

[client]
remote = ["analyze"]
"#;

fn trip(key: &str, net: f64, closed_ms: i64) -> Value {
    let mut v = serde_json::to_value(Trip {
        key: key.into(),
        inst: "BTC-USDT-SWAP".into(),
        base: "BTC".into(),
        dir: Dir::Long,
        opened_ms: closed_ms - 60_000,
        closed_ms,
        entry_px: 100.0,
        exit_px: 101.0,
        max_qty: 1.0,
        notional: 100.0,
        gross: net,
        fee: 0.0,
        funding: 0.0,
        net,
        liquidated: false,
        carried: false,
        leverage: None,
    })
    .unwrap();
    v["facts"] = Value::Null;
    v
}

#[tokio::test]
async fn dev_mode_wasm_plugins_and_the_event_stream() {
    let (app, state, d) = app().await;
    let c = login(&app).await;
    dev_plugin(d.path(), "acme-stats", "acme-stats.wasm", STATS);
    dev_plugin(d.path(), "hostile", "hostile-analyzer.wasm", HOSTILE);
    std::fs::remove_file(d.path().join("plugins/dev/hostile/client.js")).unwrap();

    // Nothing loads while developer mode is off.
    let (_, v, _) = call(&app, "GET", "/api/kernel/plugins", json!({}), Some(&c)).await;
    assert!(!v.to_string().contains("acme.stats"));
    let (st, v, _) = call(
        &app,
        "PUT",
        "/api/kernel/dev-mode",
        json!({"on": true}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["loaded"], json!(["acme.stats", "acme.hostile"]), "{v}");
    let (_, v, _) = call(&app, "GET", "/api/kernel/plugins", json!({}), Some(&c)).await;
    let p = plugin(&v, "acme.stats");
    assert_eq!(p["trust"], "developer");
    assert_eq!(p["enabled"], false, "default off");
    assert_eq!(p["client"]["sandbox"], true);
    let (st, v, _) = call(
        &app,
        "POST",
        "/api/kernel/plugins/acme.stats/enable",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["status"]["state"], "active", "{v}");

    // Two closed trades on an account whose label must never show.
    sqlx::query("INSERT INTO accounts (id, exchange, label, account_kind, secret, created_at) VALUES (1, 'okx', 'MY-PRIVATE-LABEL', 'okx', '', 0)")
        .execute(&state.db).await.unwrap();
    state.plug.labels.refresh(&state.db).await;
    let now = crate::now_ms();
    for (k, net) in [("a", 30.0), ("b", -10.0)] {
        sqlx::query("INSERT INTO trips (account_id, key, source, opened_ms, closed_ms, net, data) VALUES (1, ?, 'test', ?, ?, ?, ?)")
            .bind(k).bind(now - 120_000).bind(now - 60_000).bind(net)
            .bind(trip(k, net, now - 60_000).to_string())
            .execute(&state.db).await.unwrap();
    }

    // rpc: listed methods only, behind the session.
    let (st, v, _) = call(
        &app,
        "POST",
        "/api/p/acme.stats/rpc/analyze",
        json!({"days": 30}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["total"]["trades"], 2, "{v}");
    assert_eq!(v["total"]["net"], 20.0);
    assert!(!v.to_string().contains("MY-PRIVATE-LABEL"));
    let (st, _, _) = call(
        &app,
        "POST",
        "/api/p/acme.stats/rpc/analyze",
        json!({}),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _, _) = call(
        &app,
        "POST",
        "/api/p/acme.stats/rpc/other",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, v, _) = call(
        &app,
        "GET",
        "/api/p/acme.stats/stats?days=30",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["total"]["trades"], 2);

    // The bundle is served while the plugin is on; the component never is.
    let get = |uri: &str| {
        let (app, uri, c) = (app.clone(), uri.to_string(), c.clone());
        async move {
            app.oneshot(
                Request::get(&uri)
                    .header("cookie", c)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
        }
    };
    assert_eq!(get("/plugins/acme.stats/client.js").await, StatusCode::OK);
    assert_eq!(
        get("/plugins/acme.stats/plugin.wasm").await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get("/plugins/acme.stats/..%2Fplugin.toml").await,
        StatusCode::NOT_FOUND
    );
    let (_, v, _) = call(
        &app,
        "GET",
        "/api/kernel/client-plugins",
        json!({}),
        Some(&c),
    )
    .await;
    let cp = &v["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["manifest"]["id"] == "acme.stats")
        .unwrap()
        .clone();
    assert_eq!(cp["bundle"], "/plugins/acme.stats/client.js");
    assert_eq!(cp["manifest"]["sandbox"], true);
    assert_eq!(cp["manifest"]["client"]["remote"], json!(["analyze"]));
    assert_eq!(
        cp["manifest"]["events"]["listen"],
        json!(["trade.closed@1"])
    );

    // An ungranted host is refused before anything leaves the server.
    let (st, v, _) = call(
        &app,
        "POST",
        "/api/p/acme.hostile/rpc/analyze",
        json!("fetch-ungranted"),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert!(
        v["error"].as_str().unwrap().contains("net:evil.example"),
        "{v}"
    );
    let (st, v, _) = call(
        &app,
        "POST",
        "/api/p/acme.hostile/rpc/analyze",
        json!("trades"),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "no read:trades: {v}");

    // The event stream: only events a browser plugin may hear (per plugin, by its grants), tagged with who may
    // receive them, labels stripped, heartbeats.
    let res = app
        .clone()
        .oneshot(
            Request::get("/api/kernel/events")
                .header("cookie", &c)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    let mut body = res.into_body();
    let k = state.kernel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        k.emit(sealpilot_kernel::events::DayClosed {
            day: "2026-01-01".into(),
            tz: "UTC".into(),
        })
        .await
        .unwrap();
        // Account 2 is outside acme.stats's grant: no browser plugin may receive it.
        k.emit(TradeClosed {
            account: 2,
            key: "OTHER-ACCOUNT".into(),
            trip: serde_json::from_value(trip("OTHER-ACCOUNT", 1.0, 0)).unwrap(),
            history_key: None,
            reported: None,
            seen: None,
            test: false,
        })
        .await
        .unwrap();
        k.emit(TradeClosed {
            account: 1,
            key: "c".into(),
            trip: Trip {
                key: "MY-PRIVATE-LABEL c".into(),
                ..serde_json::from_value(trip("c", 5.0, 0)).unwrap()
            },
            history_key: None,
            reported: None,
            seen: None,
            test: false,
        })
        .await
        .unwrap();
    });
    let mut seen = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !seen.contains("[account] c") {
        let frame = tokio::time::timeout_at(deadline, body.frame())
            .await
            .expect("an event")
            .unwrap()
            .unwrap();
        if let Ok(b) = frame.into_data() {
            seen.push_str(&String::from_utf8_lossy(&b));
        }
    }
    assert!(seen.contains("\"type\":\"trade.closed@1\""), "{seen}");
    assert!(
        !seen.contains("day.closed"),
        "no browser plugin listens to it: {seen}"
    );
    assert!(!seen.contains("MY-PRIVATE-LABEL"), "{seen}");
    // acme.stats's grant covers account 1 only: the account-2 event may reach plugins that read every
    // account (rules.core's page), never acme.stats.
    let frames: Vec<&str> = seen.lines().filter(|l| l.starts_with("data:")).collect();
    for f in frames.iter().filter(|f| f.contains("OTHER-ACCOUNT")) {
        assert!(!f.contains("acme.stats"), "outside acme.stats's grant: {f}");
    }
    assert!(
        frames
            .iter()
            .any(|f| f.contains("[account] c") && f.contains("\"acme.stats\"")),
        "{seen}"
    );
    assert!(seen.contains("[account] c"), "{seen}");

    // Developer mode off: the plugins are gone.
    call(
        &app,
        "PUT",
        "/api/kernel/dev-mode",
        json!({"on": false}),
        Some(&c),
    )
    .await;
    let (st, _, _) = call(
        &app,
        "POST",
        "/api/p/acme.stats/rpc/analyze",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, v, _) = call(&app, "GET", "/api/kernel/plugins", json!({}), Some(&c)).await;
    assert!(!v.to_string().contains("acme.stats"));
}

#[tokio::test]
async fn page_csp_allows_the_plugin_sandbox_only() {
    let (app, _, _d) = app().await;
    for uri in ["/", "/health", "/api/session"] {
        let res = app
            .clone()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            res.headers()["content-security-policy"],
            "default-src 'self'; script-src 'self' 'sha256-xl18r3Hg2ckfyG9x1BFPmIeJKgJOmeRrPvA5mwojkZA=' blob:; img-src 'self' data: blob:; font-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
            "{uri}"
        );
    }
    // Plugin routes get it too.
    let res = app
        .oneshot(
            Request::post("/hook/health.ios-shortcut/")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(res.headers().get("content-security-policy").is_some());
}

mod install;
mod process_routes;

/// The iPhone Health card goes through ai.mind's own routes, which reach health.ios-shortcut through the
/// kernel (`read:health`, `write:health`). The Shortcut's old hook address checks the same token. A token the
/// app kept before the plugin moves into the plugin at start.
#[tokio::test]
async fn health_card_goes_through_ai_mind_and_the_kernel() {
    use sealpilot_kernel::HealthLink;
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir.path().join("t.db")).await.unwrap();
    let legacy = "sph_from_before_the_plugin";
    sqlx::query("INSERT INTO settings (key, value) VALUES ('health', ?)")
        .bind(
            json!({
                "token_hash": sealpilot_plugin_health_ios_shortcut::token_hash(legacy),
                "token_created_at": 5,
            })
            .to_string(),
        )
        .execute(&db)
        .await
        .unwrap();
    let state = build_state(
        db,
        crypto::Sealer::new(&[1; 32]),
        false,
        Some("tok".into()),
        dir.path().to_path_buf(),
    )
    .await
    .unwrap();
    plug::ready(&state).await;
    let app = router(state.clone());
    let c = login(&app).await;

    // Moved: the app keeps no token, the plugin has it.
    let kept: String = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'health'")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert!(!kept.contains("token_hash"), "{kept}");
    let (st, v, _) = call(&app, "GET", "/api/p/ai.mind/health", json!({}), Some(&c)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["token_set"], true, "{v}");
    assert_eq!(v["token_created_at"], 5);
    let (st, _) = post_raw(
        &app,
        "/hook/health",
        json!({"steps": 10}).to_string(),
        Some(("authorization", &format!("Bearer {legacy}"))),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "the old token keeps working");
    let (_, v, _) = call(&app, "GET", "/api/p/ai.mind/health", json!({}), Some(&c)).await;
    assert_eq!(v["days"].as_array().unwrap().len(), 1, "{v}");
    assert!(v["last_at"].is_i64(), "{v}");

    // A new token from the card replaces the old one, on the old hook address too.
    let (st, v, _) = call(&app, "POST", "/api/p/ai.mind/health/token", json!({}), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{v}");
    let (st, v, _) = call(
        &app,
        "POST",
        "/api/p/ai.mind/health/token",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let token = v["token"].as_str().unwrap().to_string();
    let link = state.kernel.service::<dyn HealthLink>().unwrap();
    assert!(link.check_token(&token).await.unwrap());
    assert!(!link.check_token(legacy).await.unwrap());
    let (st, _) = post_raw(&app, &format!("/hook/health/{legacy}"), "{}", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Disconnect with the data: no token, no days.
    let (st, v, _) = call(
        &app,
        "DELETE",
        "/api/p/ai.mind/health/token?data=1",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (_, v, _) = call(&app, "GET", "/api/p/ai.mind/health", json!({}), Some(&c)).await;
    assert_eq!(v["token_set"], false, "{v}");
    assert_eq!(v["days"], json!([]), "{v}");
    let (st, _) = post_raw(
        &app,
        "/hook/health",
        "{}",
        Some(("authorization", &format!("Bearer {token}"))),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // With the health plugin off, the card's writes say so.
    state
        .kernel
        .disable(sealpilot_plugin_health_ios_shortcut::ID)
        .await
        .unwrap();
    let (st, v, _) = call(
        &app,
        "POST",
        "/api/p/ai.mind/health/token",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{v}");
}

/// Custom rules belong to rules.custom: its routes and the app's old `/api/custom-rules` paths (forwards) do the
/// same, and the trades a rule sees carry the add counts the app's trade store reads from the trips' fills.
#[tokio::test]
async fn custom_rules_through_the_plugin_and_the_old_paths() {
    let (app, state, _d) = app().await;
    let c = login(&app).await;
    sqlx::query("INSERT INTO accounts (id, exchange, label, account_kind, secret, created_at) VALUES (1, 'okx', 'Main', 'okx', '', 0)")
        .execute(&state.db)
        .await
        .unwrap();
    for (i, facts) in [
        (
            1,
            json!({"fills": 4, "orders": 4, "taker_share": 0.5, "adds": 3, "adds_loser": 2}),
        ),
        (2, Value::Null),
    ] {
        let mut t = trip(&format!("t{i}"), -1.0, i * 3_600_000);
        t["facts"] = facts;
        sqlx::query("INSERT INTO trips (account_id, key, source, opened_ms, closed_ms, net, data) VALUES (1, ?, 'test', ?, ?, ?, ?)")
            .bind(format!("t{i}"))
            .bind(i * 3_600_000 - 60_000)
            .bind(i * 3_600_000)
            .bind(-1.0)
            .bind(t.to_string())
            .execute(&state.db)
            .await
            .unwrap();
    }
    let src = "export default { name: 'Adds', check(ctx) { const [a, b] = ctx.trades; ctx.alert(`${a.adds}/${a.addsToLoser} ${b.adds} ${a.accountLabel}`) } }";
    for (base, id_path) in [
        ("/api/custom-rules", "/api/custom-rules"),
        ("/api/p/rules.custom/rules", "/api/p/rules.custom/rules"),
    ] {
        let test = if base.starts_with("/api/p/") {
            "/api/p/rules.custom/test".to_string()
        } else {
            "/api/custom-rules/test".to_string()
        };
        let (st, v, _) = call(&app, "GET", base, json!({}), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{base}: {v}");
        let (st, v, _) = call(
            &app,
            "POST",
            base,
            json!({"source": src, "enabled": false}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{base}: {v}");
        assert_eq!(v["name"], "Adds");
        let id = v["id"].as_i64().unwrap();
        let (st, v, _) = call(
            &app,
            "PUT",
            &format!("{id_path}/{id}"),
            json!({"enabled": true}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["enabled"], true);
        let (_, v, _) = call(&app, "GET", base, json!({}), Some(&c)).await;
        assert_eq!(v.as_array().unwrap().len(), 1, "{v}");
        let (st, v, _) = call(
            &app,
            "POST",
            &test,
            json!({"source": src, "days": 1}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["now"][0]["text"], "3/2 null Main", "{v}");
        let (st, v, _) = call(
            &app,
            "POST",
            base,
            json!({"source": "export default { check() {} }"}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert!(v["error"]
            .as_str()
            .unwrap()
            .contains("give the rule a name"));
        let (st, _, _) = call(
            &app,
            "DELETE",
            &format!("{id_path}/{id}"),
            json!({}),
            Some(&c),
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT);
    }
    // The specification, at both addresses.
    for p in ["/api/custom-rules/spec", "/api/p/rules.custom/spec"] {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(p)
                    .header("cookie", &c)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{p}");
        assert!(res.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/markdown"));
    }
    // With rules.custom off, the old paths answer 404 like the plugin's own.
    let (st, _, _) = call(
        &app,
        "POST",
        "/api/kernel/plugins/rules.custom/disable",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = call(&app, "GET", "/api/custom-rules", json!({}), Some(&c)).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}
