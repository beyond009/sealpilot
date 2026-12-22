//! Process plugins' HTTP routes: `/api/p/<id>/*` behind the owner's session and `/hook/<id>/*` behind the hook
//! token, body cap and rate limit, forwarded to a fake process as signed `route.handle` JSON-RPC requests.

use super::*;
use std::sync::{Arc, Mutex};

const ROUTED: &str = r#"
id = "acme.routed"
name = { zh = "路由进程", en = "Routed process" }
version = "0.1.0"
api = "1"
kind = "process"
default = "off"

[permissions]
routes = ["api", "hook"]
"#;

const UNROUTED: &str = r#"
id = "acme.unrouted"
name = { zh = "无路由进程", en = "Unrouted process" }
version = "0.1.0"
api = "1"
kind = "process"
default = "off"
"#;

const NO_WEBHOOK: &str = r#"
id = "acme.nowebhook"
name = { zh = "无回调进程", en = "No webhook" }
version = "0.1.0"
api = "1"
kind = "process"
default = "off"

[permissions]
routes = ["api"]
"#;

/// What the fake process received: the signature header and the raw body.
type Seen = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

/// A fake process: answers `route.handle` by echoing the request, with a few special paths.
async fn fake_process(seen: Seen) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = Router::new().route(
        "/rpc",
        axum::routing::post(move |h: axum::http::HeaderMap, b: axum::body::Bytes| {
            let seen = seen.clone();
            async move {
                let sig = h
                    .get("x-sealpilot-signature")
                    .map(|v| v.to_str().unwrap().to_string())
                    .unwrap_or_default();
                seen.lock().unwrap().push((sig, b.to_vec()));
                let req: Value = serde_json::from_slice(&b).unwrap();
                let p = &req["params"];
                let reply = match p["path"].as_str().unwrap_or("") {
                    "/missing" => {
                        json!({"jsonrpc": "2.0", "id": req["id"], "error": {"code": -32601, "message": "no such page"}})
                    }
                    "/binary" => json!({"jsonrpc": "2.0", "id": req["id"], "result": {
                        "status": 201, "headers": [["content-type", "application/octet-stream"]],
                        "body_base64": "AAEC/w==",
                    }}),
                    "/bad" => json!({"jsonrpc": "2.0", "id": req["id"], "result": {"status": 42}}),
                    _ => json!({"jsonrpc": "2.0", "id": req["id"], "result": {
                        "status": 200,
                        "headers": [
                            ["content-type", "application/json"],
                            ["x-proc", "yes"],
                            ["set-cookie", "sp_session=stolen"],
                            ["access-control-allow-origin", "*"],
                            ["transfer-encoding", "chunked"],
                        ],
                        "body": json!({"echo": p}).to_string(),
                    }}),
                };
                Json(reply)
            }
        }),
    );
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}/rpc")
}

async fn raw(
    app: &Router,
    method: &str,
    uri: &str,
    body: impl Into<Body>,
    headers: &[(&str, &str)],
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut r = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        r = r.header(*k, *v);
    }
    let res = app
        .clone()
        .oneshot(r.body(body.into()).unwrap())
        .await
        .unwrap();
    let st = res.status();
    let h = res.headers().clone();
    let b = axum::body::to_bytes(res.into_body(), 4 << 20)
        .await
        .unwrap();
    (st, h, b.to_vec())
}

/// The last `route.handle` the fake process got, after checking its signature against the plugin's token.
fn last_forward(seen: &Seen, token: &str) -> Value {
    use hmac::{KeyInit, Mac};
    let (sig, body) = seen.lock().unwrap().last().cloned().expect("a forward");
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(
        crate::plug::process::hash_token(token).as_bytes(),
    )
    .unwrap();
    mac.update(&body);
    assert_eq!(
        sig,
        format!("sha256={}", hex::encode(mac.finalize().into_bytes())),
        "signed with sha256(token)"
    );
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["method"], "route.handle");
    v["params"].clone()
}

/// Registers a process plugin from the page and turns it on.
async fn register(app: &Router, c: &str, id: &str, manifest: &str, webhook: Option<&str>) {
    let (st, v, _) = call(
        app,
        "POST",
        "/api/kernel/process",
        json!({"manifest": manifest, "webhook": webhook}),
        Some(c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v, _) = call(
        app,
        "POST",
        &format!("/api/kernel/plugins/{id}/enable"),
        json!({}),
        Some(c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn process_routes_and_hooks_are_forwarded_with_the_kernel_checks() {
    let (app, _state, _dir) = app().await;
    let c = login(&app).await;
    let (st, _, _) = call(
        &app,
        "PUT",
        "/api/kernel/dev-mode",
        json!({"on": true}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let seen: Seen = Arc::default();
    let webhook = fake_process(seen.clone()).await;

    let (st, v, _) = call(
        &app,
        "POST",
        "/api/kernel/process",
        json!({"manifest": ROUTED, "webhook": webhook}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let token = v["token"].as_str().unwrap().to_string();
    // Registered off: nothing is mounted yet.
    let (st, _, _) = raw(
        &app,
        "GET",
        "/api/p/acme.routed/hello",
        Body::empty(),
        &[("cookie", &c)],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, v, _) = call(
        &app,
        "POST",
        "/api/kernel/plugins/acme.routed/enable",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");

    // /api/p: the owner's session first.
    let (st, _, _) = raw(
        &app,
        "GET",
        "/api/p/acme.routed/hello?x=1",
        Body::empty(),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(
        seen.lock().unwrap().is_empty(),
        "nothing forwarded without a session"
    );
    let (st, h, b) = raw(
        &app,
        "POST",
        "/api/p/acme.routed/hello?x=1",
        r#"{"a":1}"#,
        &[
            ("cookie", &c),
            ("authorization", "Bearer owner-secret"),
            ("x-custom", "kept"),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    assert_eq!(h.get("x-proc").unwrap(), "yes");
    assert!(
        h.get("set-cookie").is_none(),
        "a process cannot set cookies"
    );
    assert!(h.get("access-control-allow-origin").is_none());
    assert!(h.get("transfer-encoding").is_none());
    let echo: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(echo["echo"]["path"], "/hello");
    let p = last_forward(&seen, &token);
    assert_eq!(p["route"], "api");
    assert_eq!(p["method"], "POST");
    assert_eq!(p["path"], "/hello");
    assert_eq!(p["query"], "x=1");
    assert_eq!(p["body"], r#"{"a":1}"#);
    let headers = p["headers"].to_string();
    assert!(headers.contains("x-custom"), "{headers}");
    assert!(
        !headers.contains("cookie") && !headers.contains("owner-secret"),
        "the session and Authorization never reach the process: {headers}"
    );

    // The process's errors and replies map to HTTP.
    let (st, _, _) = raw(
        &app,
        "GET",
        "/api/p/acme.routed/missing",
        Body::empty(),
        &[("cookie", &c)],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, h, b) = raw(
        &app,
        "GET",
        "/api/p/acme.routed/binary",
        Body::empty(),
        &[("cookie", &c)],
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(h.get("content-type").unwrap(), "application/octet-stream");
    assert_eq!(b, vec![0, 1, 2, 255]);
    let (st, _, _) = raw(
        &app,
        "GET",
        "/api/p/acme.routed/bad",
        Body::empty(),
        &[("cookie", &c)],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    // A binary request body goes as base64.
    raw(
        &app,
        "PUT",
        "/api/p/acme.routed/upload",
        vec![0xffu8, 0x00],
        &[("cookie", &c)],
    )
    .await;
    let p = last_forward(&seen, &token);
    assert_eq!(
        (p["method"].as_str(), p["body_base64"].as_str()),
        (Some("PUT"), Some("/wA="))
    );
    // /api/p bodies are capped.
    let (st, _, _) = raw(
        &app,
        "POST",
        "/api/p/acme.routed/big",
        vec![b'x'; (1 << 20) + 1],
        &[("cookie", &c)],
    )
    .await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);

    // /hook: the kernel's hook token, then the body cap, then the hourly rate.
    let n = seen.lock().unwrap().len();
    let (st, _, _) = raw(&app, "POST", "/hook/acme.routed/in", "{}", &[]).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "no hook token set");
    let (st, _, _) = raw(
        &app,
        "POST",
        "/hook/acme.routed/in",
        "{}",
        &[("cookie", &c)],
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "the session is no hook token");
    let (st, v, _) = call(
        &app,
        "POST",
        "/api/kernel/plugins/acme.routed/hook-token",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let hook_token = v["token"].as_str().unwrap().to_string();
    let (st, _, _) = raw(&app, "POST", "/hook/acme.routed/in?token=wrong", "{}", &[]).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(
        seen.lock().unwrap().len(),
        n,
        "nothing forwarded without the token"
    );
    let (st, _, b) = raw(
        &app,
        "POST",
        &format!("/hook/acme.routed/in?token={hook_token}&k=v"),
        r#"{"steps":1}"#,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let p = last_forward(&seen, &token);
    assert_eq!(p["route"], "hook");
    assert_eq!(p["path"], "/in");
    assert_eq!(
        p["query"], "k=v",
        "the hook token never reaches the process"
    );
    assert!(!p.to_string().contains(&hook_token));
    let bearer = format!("Bearer {hook_token}");
    let (st, _, _) = raw(
        &app,
        "POST",
        "/hook/acme.routed/in",
        "x".repeat(70_000),
        &[("authorization", &bearer)],
    )
    .await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    let mut limited = false;
    for _ in 0..130 {
        let (st, h, _) = raw(
            &app,
            "POST",
            "/hook/acme.routed/in",
            "{}",
            &[("authorization", &bearer)],
        )
        .await;
        if st == StatusCode::TOO_MANY_REQUESTS {
            assert!(h.get("retry-after").is_some());
            limited = true;
            break;
        }
        assert_eq!(st, StatusCode::OK);
    }
    assert!(limited, "hooks are rate limited");

    // Turned off: the routes go with it.
    let (st, _, _) = call(
        &app,
        "POST",
        "/api/kernel/plugins/acme.routed/disable",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = raw(
        &app,
        "GET",
        "/api/p/acme.routed/hello",
        Body::empty(),
        &[("cookie", &c)],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Without `route:api` / `route:hook` nothing is mounted, exactly as for a WASM plugin.
    register(&app, &c, "acme.unrouted", UNROUTED, Some(&webhook)).await;
    let n = seen.lock().unwrap().len();
    let (st, _, _) = raw(
        &app,
        "GET",
        "/api/p/acme.unrouted/hello",
        Body::empty(),
        &[("cookie", &c)],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _, _) = raw(&app, "POST", "/hook/acme.unrouted/in", "{}", &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(seen.lock().unwrap().len(), n);

    // A routed process with no webhook answers 503.
    register(&app, &c, "acme.nowebhook", NO_WEBHOOK, None).await;
    let (st, _, _) = raw(
        &app,
        "GET",
        "/api/p/acme.nowebhook/hello",
        Body::empty(),
        &[("cookie", &c)],
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
}

/// The Python example's routes, through the real router and a real `python3` process. Skipped without `python3`.
#[tokio::test]
async fn the_python_example_serves_its_routes() {
    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("python3 not found; skipped");
        return;
    }
    let (app, state, dir) = app().await;
    let c = login(&app).await;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    *state.plug.process.rpc_base.lock().unwrap() = format!("http://{addr}");
    let serve = app.clone();
    tokio::spawn(async move { axum::serve(l, serve).await.unwrap() });
    let hook = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins-examples/python-stats");
    let d = dir.path().join("plugins/process/python-stats");
    std::fs::create_dir_all(&d).unwrap();
    for f in ["plugin.toml", "stats.py"] {
        std::fs::copy(src.join(f), d.join(f)).unwrap();
    }
    std::fs::write(
        d.join("process.toml"),
        format!("command = [\"python3\", \"stats.py\"]\nwebhook = \"http://127.0.0.1:{hook}/\"\n"),
    )
    .unwrap();
    let (st, _, _) = call(
        &app,
        "PUT",
        "/api/kernel/dev-mode",
        json!({"on": true}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, v, _) = call(
        &app,
        "POST",
        "/api/kernel/plugins/acme.pystats/enable",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");

    // Once the process is up and wrote its summary, the route serves it.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    let summary = loop {
        let (st, _, b) = raw(
            &app,
            "GET",
            "/api/p/acme.pystats/summary",
            Body::empty(),
            &[("cookie", &c)],
        )
        .await;
        let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
        if st == StatusCode::OK && v["trades"].is_number() {
            break v;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no summary route: {st} {v}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    assert_eq!(summary["trades"], 0);
    let (st, _, _) = raw(
        &app,
        "GET",
        "/api/p/acme.pystats/summary",
        Body::empty(),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _, _) = raw(
        &app,
        "GET",
        "/api/p/acme.pystats/nope",
        Body::empty(),
        &[("cookie", &c)],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // The hook, with the kernel's hook token.
    let (st, v, _) = call(
        &app,
        "POST",
        "/api/kernel/plugins/acme.pystats/hook-token",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let bearer = format!("Bearer {}", v["token"].as_str().unwrap());
    let (st, _, b) = raw(
        &app,
        "POST",
        "/hook/acme.pystats/recompute",
        "{}",
        &[("authorization", &bearer)],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["trades"], 0, "{v}");

    let (st, _, _) = call(
        &app,
        "POST",
        "/api/kernel/plugins/acme.pystats/disable",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}
