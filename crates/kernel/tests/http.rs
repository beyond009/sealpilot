//! Live routes under /api/p/<id>/ and hooks under /hook/<id>/ with their limits.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use http_body_util::BodyExt;
use sealpilot_kernel::testing::{manifest_toml, test_kernel, FnPlugin};
use sealpilot_kernel::{DenyAll, HookLimits, KernelError, Plugin};
use tower::ServiceExt;

fn api_plugin() -> Box<dyn Plugin> {
    FnPlugin::new(
        &manifest_toml("acme.api", "[permissions]\nroutes = [\"api\"]"),
        |ctx, _| {
            Box::pin(async move {
                ctx.route(
                    Router::new()
                        .route("/status", get(|| async { "up" }))
                        .route(
                            "/echo-headers",
                            get(|h: axum::http::HeaderMap| async move {
                                format!(
                                    "cookie={} auth={}",
                                    h.contains_key("cookie"),
                                    h.contains_key("authorization")
                                )
                            }),
                        )
                        .route("/", get(|| async { "root" })),
                )?;
                Ok(())
            })
        },
    )
}

fn hook_plugin(limits: HookLimits) -> Box<dyn Plugin> {
    FnPlugin::new(
        &manifest_toml("acme.hook", "[permissions]\nroutes = [\"hook\"]"),
        move |ctx, _| {
            Box::pin(async move {
                ctx.hook(
                Router::new().route(
                    "/in",
                    post(|uri: axum::http::Uri, h: axum::http::HeaderMap, body: String| async move {
                        format!("{} q={} auth={}", body.len(), uri.query().unwrap_or(""), h.contains_key("authorization"))
                    }),
                ),
                limits,
            )?;
                Ok(())
            })
        },
    )
}

async fn call(app: &Router, req: Request<Body>) -> (StatusCode, String) {
    let r = app.clone().oneshot(req).await.unwrap();
    let status = r.status();
    let body = r.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).into_owned())
}

fn get_req(uri: &str) -> Request<Body> {
    Request::get(uri).body(Body::empty()).unwrap()
}

#[tokio::test]
async fn routes_come_and_go_with_the_plugin() {
    let tk = test_kernel().plugin(api_plugin()).start().await.unwrap();
    let app = tk.router();
    assert_eq!(
        call(&app, get_req("/api/p/acme.api/status")).await.0,
        StatusCode::NOT_FOUND
    );
    tk.enable("acme.api").await.unwrap();
    assert_eq!(
        call(&app, get_req("/api/p/acme.api/status")).await,
        (StatusCode::OK, "up".into())
    );
    assert_eq!(
        call(&app, get_req("/api/p/acme.api/")).await,
        (StatusCode::OK, "root".into())
    );
    assert_eq!(tk.mounted("acme.api"), (1, 0));
    tk.disable("acme.api").await.unwrap();
    assert_eq!(
        call(&app, get_req("/api/p/acme.api/status")).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(tk.mounted("acme.api"), (0, 0));
    tk.enable("acme.api").await.unwrap();
    assert_eq!(
        call(&app, get_req("/api/p/acme.api/status")).await.0,
        StatusCode::OK,
        "the same router value"
    );
}

#[tokio::test]
async fn api_routes_need_the_session_and_never_see_credentials() {
    let tk = test_kernel().plugin(api_plugin()).start().await.unwrap();
    tk.enable("acme.api").await.unwrap();
    let req = Request::get("/api/p/acme.api/echo-headers")
        .header(header::COOKIE, "session=abc")
        .header(header::AUTHORIZATION, "Bearer x")
        .body(Body::empty())
        .unwrap();
    assert_eq!(call(&tk.router(), req).await.1, "cookie=false auth=false");

    let locked = test_kernel()
        .plugin(api_plugin())
        .auth(Arc::new(DenyAll))
        .start()
        .await
        .unwrap();
    locked.enable("acme.api").await.unwrap();
    assert_eq!(
        call(&locked.router(), get_req("/api/p/acme.api/status"))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&locked.router(), get_req("/api/p/acme.none/x"))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn routes_need_the_permission() {
    let p = FnPlugin::new(&manifest_toml("acme.noroute", ""), |ctx, _| {
        Box::pin(async move {
            let e = ctx.route(Router::new()).unwrap_err();
            assert!(KernelError::is_permission_denied(&e));
            let e = ctx.hook(Router::new(), HookLimits::default()).unwrap_err();
            assert!(KernelError::is_permission_denied(&e));
            Ok(())
        })
    });
    let tk = test_kernel().plugin(p).start().await.unwrap();
    tk.enable("acme.noroute").await.unwrap();
    let log = tk.audit_log(Some("acme.noroute"), 10).await.unwrap();
    assert!(log.iter().any(|e| e.permission == "route:api" && !e.ok));
    assert!(log.iter().any(|e| e.permission == "route:hook" && !e.ok));
}

fn post_req(uri: &str, token: Option<&str>, body: &str) -> Request<Body> {
    let mut b = Request::post(uri).header(header::CONTENT_TYPE, "text/plain");
    if let Some(t) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    b.body(Body::from(body.to_string())).unwrap()
}

#[tokio::test]
async fn hook_token_body_cap_and_rate_limit() {
    let limits = HookLimits {
        max_body: 16,
        per_hour: 3,
        require_token: true,
    };
    let tk = test_kernel()
        .plugin(hook_plugin(limits))
        .start()
        .await
        .unwrap();
    tk.enable("acme.hook").await.unwrap();
    let app = tk.router();

    // 401: no token configured yet, then a missing or wrong token.
    assert_eq!(
        call(&app, post_req("/hook/acme.hook/in", Some("x"), "hi"))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let token = tk.rotate_hook_token("acme.hook").await.unwrap();
    assert_eq!(token.len(), 64);
    let stored: String =
        sqlx::query_scalar("SELECT token_sha256 FROM kernel_hook_token WHERE plugin = 'acme.hook'")
            .fetch_one(tk.pool())
            .await
            .unwrap();
    assert_ne!(stored, token, "only the hash is stored");
    assert_eq!(
        call(&app, post_req("/hook/acme.hook/in", None, "hi"))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, post_req("/hook/acme.hook/in", Some("wrong"), "hi"))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );

    // 200, and the plugin does not see the token.
    assert_eq!(
        call(&app, post_req("/hook/acme.hook/in", Some(&token), "hello")).await,
        (StatusCode::OK, "5 q= auth=false".into())
    );
    // Token in the query for senders that cannot set headers; stripped before the plugin.
    assert_eq!(
        call(
            &app,
            post_req(
                &format!("/hook/acme.hook/in?a=1&token={token}"),
                None,
                "hey"
            )
        )
        .await,
        (StatusCode::OK, "3 q=a=1 auth=false".into())
    );

    // 413: declared too large, and streamed too large without a length.
    assert_eq!(
        call(
            &app,
            post_req("/hook/acme.hook/in", Some(&token), &"x".repeat(17))
        )
        .await
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );

    // 429: the hourly budget (3) is spent: two 200s and the 413 counted.
    let r = app
        .clone()
        .oneshot(post_req("/hook/acme.hook/in", Some(&token), "x"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.headers().get(header::RETRY_AFTER).unwrap(), "3600");

    // Unknown hooks are 404 and do not touch the budget of others.
    assert_eq!(
        call(&app, post_req("/hook/acme.other/in", Some(&token), "x"))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn hook_body_cap_applies_to_streamed_bodies() {
    let limits = HookLimits {
        max_body: 8,
        per_hour: 100,
        require_token: false,
    };
    let tk = test_kernel()
        .plugin(hook_plugin(limits))
        .start()
        .await
        .unwrap();
    tk.enable("acme.hook").await.unwrap();
    let chunks: Vec<Result<&'static str, std::io::Error>> = vec![Ok("12345"), Ok("67890")];
    let body = Body::from_stream(futures_util::stream::iter(chunks));
    let req = Request::post("/hook/acme.hook/in").body(body).unwrap();
    assert_eq!(
        call(&tk.router(), req).await.0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let req = Request::post("/hook/acme.hook/in")
        .body(Body::from("1234"))
        .unwrap();
    assert_eq!(
        call(&tk.router(), req).await,
        (StatusCode::OK, "4 q= auth=false".into())
    );
    // Hooks are public: no session needed.
    assert_eq!(tk.mounted("acme.hook"), (0, 1));
}

#[tokio::test]
async fn overlapping_routes_fail_the_second_mount_only() {
    let p = FnPlugin::new(
        &manifest_toml("acme.dup", "[permissions]\nroutes = [\"api\"]"),
        |ctx, _| {
            Box::pin(async move {
                ctx.route(Router::new().route("/a", get(|| async { "a" })))?;
                assert!(ctx
                    .route(Router::new().route("/a", get(|| async { "b" })))
                    .is_err());
                ctx.route(Router::new().route("/b", get(|| async { "b" })))?;
                Ok(())
            })
        },
    );
    let tk = test_kernel().plugin(p).start().await.unwrap();
    tk.enable("acme.dup").await.unwrap();
    assert_eq!(tk.mounted("acme.dup"), (2, 0));
    assert_eq!(
        call(&tk.router(), get_req("/api/p/acme.dup/b")).await,
        (StatusCode::OK, "b".into())
    );
}
