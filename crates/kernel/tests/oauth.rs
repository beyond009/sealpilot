//! OAuth 2.0 refresh-token grants: the kernel mints access tokens and attaches them; the plugin never sees the
//! refresh token, the client secret or an access token.

use std::sync::{Arc, Mutex};

use sealpilot_kernel::testing::{manifest_toml, test_kernel, FnPlugin, Reply, TestKernel};
use sealpilot_kernel::{
    Ctx, EgressRequest, KernelError, OAuth2Grant, Plugin, ScopeProbe, SecretPlacement, SecretRef,
    TokenBody,
};
use serde_json::json;

const REFRESH: &str = "rt-REFRESH-1234567890";
const CLIENT_SECRET: &str = "cs-CLIENTSECRET-0987";
const AUTH: &str = "auth.example.com";
const API: &str = "api.example.com";

fn holder(id: &str, extra: &str, slot: Arc<Mutex<Option<Ctx>>>) -> Box<dyn Plugin> {
    FnPlugin::new(&manifest_toml(id, extra), move |ctx, _| {
        let slot = slot.clone();
        Box::pin(async move {
            *slot.lock().unwrap() = Some(ctx);
            Ok(())
        })
    })
}

async fn with_ctx(id: &str, extra: &str) -> (TestKernel, Ctx) {
    let slot = Arc::new(Mutex::new(None));
    let tk = test_kernel()
        .plugin(holder(id, extra, slot.clone()))
        .start()
        .await
        .unwrap();
    tk.enable(id).await.unwrap();
    let ctx = slot.lock().unwrap().clone().unwrap();
    tk.resolver.set(AUTH, &["93.184.216.34"]);
    tk.resolver.set(API, &["93.184.216.34"]);
    tk.secrets
        .insert("exchange/7/passphrase", REFRESH.as_bytes());
    tk.secrets
        .insert("exchange/7/secret", CLIENT_SECRET.as_bytes());
    (tk, ctx)
}

const GRANTED: &str = "[permissions]\nnet = [\"auth.example.com\", \"api.example.com\"]\nsecrets = [\"sign:exchange\"]";

fn jwt(claims: serde_json::Value) -> String {
    use base64::Engine as _;
    let e = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
    format!(
        "{}.{}.c2lnbmF0dXJl",
        e(br#"{"alg":"ES256","typ":"JWT"}"#),
        e(claims.to_string().as_bytes())
    )
}

fn token_reply(token: &str, scope: Option<&str>) -> Reply {
    let mut v = json!({"access_token": token, "token_type": "Bearer", "expires_in": 900});
    if let Some(s) = scope {
        v["scope"] = json!(s);
    }
    Reply {
        body: v.to_string(),
        ..Reply::default()
    }
}

fn grant() -> OAuth2Grant {
    OAuth2Grant {
        client_secret: Some(SecretRef::exchange(7, "secret")),
        body: TokenBody::Json,
        headers: vec![("user-agent".into(), "sealpilot/0.1".into())],
        ..OAuth2Grant::new(format!("https://{AUTH}/oauth/token"))
    }
}

fn api_get(path: &str) -> EgressRequest {
    EgressRequest::get(format!("https://{API}{path}")).with_secret(
        SecretRef::exchange(7, "passphrase"),
        SecretPlacement::OAuth2Bearer(Box::new(grant())),
    )
}

fn kerr(e: &anyhow::Error) -> KernelError {
    KernelError::of(e)
        .cloned()
        .unwrap_or_else(|| panic!("not a kernel error: {e:#}"))
}

#[tokio::test]
async fn the_kernel_mints_caches_and_attaches_the_access_token() {
    let (tk, ctx) = with_ctx("exchange.oauth", GRANTED).await;
    let access = jwt(json!({"sub": "u1", "scope": "read"}));
    tk.transport.reply(AUTH, token_reply(&access, None));
    // The API echoes everything it was sent; the plugin must not get any of it back.
    tk.transport.reply(
        API,
        Reply {
            body: format!(r#"{{"echo":"Bearer {access} {REFRESH} {CLIENT_SECRET}","data":1}}"#),
            ..Reply::default()
        },
    );
    let http = ctx.http();
    let a = http.send(api_get("/accounts")).await.unwrap();
    let b = http.send(api_get("/positions")).await.unwrap();
    for r in [&a, &b] {
        let text = r.text();
        assert!(text.contains(r#""data":1"#), "{text}");
        for s in [access.as_str(), REFRESH, CLIENT_SECRET] {
            assert!(!text.contains(s), "the plugin saw a secret: {text}");
        }
    }

    // One token request for two API calls; the token request carries the grant, the API calls the token.
    let to_auth = tk.transport.sent_to(AUTH);
    assert_eq!(to_auth.len(), 1, "the access token is cached");
    assert_eq!(to_auth[0].method, "POST");
    assert_eq!(to_auth[0].header("content-type"), Some("application/json"));
    assert_eq!(to_auth[0].header("user-agent"), Some("sealpilot/0.1"));
    assert_eq!(
        to_auth[0].json(),
        json!({"grant_type": "refresh_token", "refresh_token": REFRESH, "client_secret": CLIENT_SECRET})
    );
    assert_eq!(to_auth[0].header("authorization"), None);
    let to_api = tk.transport.sent_to(API);
    assert_eq!(to_api.len(), 2);
    for s in &to_api {
        assert_eq!(
            s.header("authorization"),
            Some(format!("Bearer {access}").as_str())
        );
        let all = format!("{s:?}");
        assert!(!all.contains(REFRESH) && !all.contains(CLIENT_SECRET));
    }

    // Audited: both hosts and the secrets' use, never a secret.
    tk.flush_audit().await;
    let log = tk.audit_log(Some("exchange.oauth"), 50).await.unwrap();
    assert!(log
        .iter()
        .any(|e| e.ok && e.permission == "net:auth.example.com"));
    assert!(log
        .iter()
        .any(|e| e.ok && e.permission == "net:api.example.com"));
    assert!(log
        .iter()
        .any(|e| e.ok && e.permission == "secrets:sign:exchange"));
    let text = format!("{log:?}");
    for s in [access.as_str(), REFRESH, CLIENT_SECRET] {
        assert!(!text.contains(s));
    }
}

#[tokio::test]
async fn a_401_drops_the_token_and_a_get_is_tried_once_more() {
    let (tk, ctx) = with_ctx("exchange.oauth", GRANTED).await;
    tk.transport.queue(
        AUTH,
        vec![
            token_reply("tok-old-0001", None),
            token_reply("tok-new-0002", None),
        ],
    );
    tk.transport.queue(
        API,
        vec![
            Reply {
                status: 401,
                body: r#"{"error":{"code":"unauthorized","message":"expired"}}"#.into(),
                ..Reply::default()
            },
            Reply::default(),
        ],
    );
    let r = ctx.http().send(api_get("/x")).await.unwrap();
    assert_eq!(r.status, 200);
    let to_api = tk.transport.sent_to(API);
    assert_eq!(
        to_api[0].header("authorization"),
        Some("Bearer tok-old-0001")
    );
    assert_eq!(
        to_api[1].header("authorization"),
        Some("Bearer tok-new-0002")
    );
    assert_eq!(tk.transport.sent_to(AUTH).len(), 2);

    // A POST is not repeated; its 401 still drops the token, so the next request gets a new one.
    tk.transport.clear();
    tk.transport.queue(
        API,
        vec![Reply {
            status: 401,
            ..Reply::default()
        }],
    );
    tk.transport
        .queue(AUTH, vec![token_reply("tok-third-003", None)]);
    let post = EgressRequest::post(format!("https://{API}/y")).with_secret(
        SecretRef::exchange(7, "passphrase"),
        SecretPlacement::OAuth2Bearer(Box::new(grant())),
    );
    assert_eq!(ctx.http().send(post).await.unwrap().status, 401);
    assert_eq!(tk.transport.sent_to(API).len(), 1);
    ctx.http().send(api_get("/z")).await.unwrap();
    assert_eq!(
        tk.transport
            .sent_to(API)
            .last()
            .unwrap()
            .header("authorization"),
        Some("Bearer tok-third-003")
    );
}

#[tokio::test]
async fn a_refused_grant_fails_without_quoting_the_answer() {
    let (tk, ctx) = with_ctx("exchange.oauth", GRANTED).await;
    tk.transport.reply(
        AUTH,
        Reply {
            status: 401,
            body: format!(
                r#"{{"error":"invalid_grant","error_description":"bad token {REFRESH}"}}"#
            ),
            ..Reply::default()
        },
    );
    let e = ctx.http().send(api_get("/x")).await.unwrap_err();
    let msg = format!("{e:#}");
    assert!(
        msg.contains("invalid_grant") && msg.contains("401"),
        "{msg}"
    );
    assert!(!msg.contains(REFRESH));
    assert!(
        tk.transport.sent_to(API).is_empty(),
        "no API call without a token"
    );
}

#[tokio::test]
async fn the_grant_needs_the_permission_and_a_manifest_host() {
    // No secrets:sign:exchange: refused before anything is sent.
    let (tk, ctx) = with_ctx(
        "exchange.nosecret",
        "[permissions]\nnet = [\"auth.example.com\", \"api.example.com\"]",
    )
    .await;
    let e = ctx.http().send(api_get("/x")).await.unwrap_err();
    assert!(
        matches!(kerr(&e), KernelError::PermissionDenied { .. }),
        "{e:#}"
    );
    let e = ctx
        .vault()
        .oauth2_probe(&SecretRef::exchange(7, "passphrase"), &grant(), "trade")
        .await
        .unwrap_err();
    assert!(matches!(kerr(&e), KernelError::PermissionDenied { .. }));
    assert!(tk.transport.sent().is_empty());

    // The token endpoint must be a manifest host too: the refresh token cannot be sent anywhere else.
    let (tk, ctx) = with_ctx(
        "exchange.onlyapi",
        "[permissions]\nnet = [\"api.example.com\"]\nsecrets = [\"sign:exchange\"]",
    )
    .await;
    let e = ctx.http().send(api_get("/x")).await.unwrap_err();
    assert!(
        matches!(kerr(&e), KernelError::PermissionDenied { .. }),
        "{e:#}"
    );
    assert!(tk.transport.sent().is_empty());

    // An llm key is not usable as an exchange grant (the scope decides the permission).
    let (tk, ctx) = with_ctx("exchange.oauth", GRANTED).await;
    tk.secrets.insert("llm/openai", b"sk-llm-key-123");
    let req = EgressRequest::get(format!("https://{API}/x")).with_secret(
        SecretRef::llm("openai"),
        SecretPlacement::OAuth2Bearer(Box::new(grant())),
    );
    let e = ctx.http().send(req).await.unwrap_err();
    assert!(
        matches!(kerr(&e), KernelError::PermissionDenied { .. }),
        "{e:#}"
    );
}

#[tokio::test]
async fn scopes_and_probes_report_only_scope_names() {
    let (tk, ctx) = with_ctx("exchange.oauth", GRANTED).await;
    let v = ctx.vault();
    let r = SecretRef::exchange(7, "passphrase");

    // From the JWT's claim.
    tk.transport.queue(
        AUTH,
        vec![token_reply(&jwt(json!({"scope": "read openid"})), None)],
    );
    let s = v.oauth2_scopes(&r, &grant()).await.unwrap();
    assert_eq!(
        s.scopes,
        Some(vec!["read".to_string(), "openid".to_string()])
    );
    assert_eq!(s.expires_in, Some(900));
    // From the answer's `scope`, which wins.
    tk.transport.queue(
        AUTH,
        vec![token_reply(
            &jwt(json!({"scope": "read"})),
            Some("read trade"),
        )],
    );
    let s = v.oauth2_scopes(&r, &grant()).await.unwrap();
    assert_eq!(
        s.scopes,
        Some(vec!["read".to_string(), "trade".to_string()])
    );
    // Neither: unknown.
    tk.transport
        .queue(AUTH, vec![token_reply("opaque-token-xyz", None)]);
    assert_eq!(v.oauth2_scopes(&r, &grant()).await.unwrap().scopes, None);

    // Probes ask for exactly that scope; the token is never cached or handed out.
    tk.transport.clear();
    tk.transport.queue(
        AUTH,
        vec![
            token_reply("tok-trade-scope", None),
            token_reply(&jwt(json!({"scope": "read"})), None),
            Reply {
                status: 400,
                body: r#"{"error":"invalid_scope","error_description":"scope not granted"}"#.into(),
                ..Reply::default()
            },
            Reply {
                status: 500,
                body: "oops".into(),
                ..Reply::default()
            },
            Reply {
                status: 403,
                body: r#"{"error":{"code":"not_permitted","message":"no"}}"#.into(),
                ..Reply::default()
            },
        ],
    );
    assert_eq!(
        v.oauth2_probe(&r, &grant(), "trade").await.unwrap(),
        ScopeProbe::Granted { scopes: None }
    );
    // A server that ignores the narrower request hands out the grant's own scopes: the caller can tell.
    assert_eq!(
        v.oauth2_probe(&r, &grant(), "trade").await.unwrap(),
        ScopeProbe::Granted {
            scopes: Some(vec!["read".into()])
        }
    );
    assert_eq!(
        v.oauth2_probe(&r, &grant(), "trade").await.unwrap(),
        ScopeProbe::Refused {
            error: "invalid_scope".into()
        }
    );
    assert_eq!(
        v.oauth2_probe(&r, &grant(), "trade").await.unwrap(),
        ScopeProbe::Unclear { status: 500 }
    );
    assert_eq!(
        v.oauth2_probe(&r, &grant(), "trade").await.unwrap(),
        ScopeProbe::Refused {
            error: "not_permitted".into()
        }
    );
    let sent = tk.transport.sent_to(AUTH);
    assert_eq!(sent[0].json()["scope"], "trade");
    // The probe's token was not cached: an API call asks for its own.
    tk.transport.reply(AUTH, token_reply("tok-for-api", None));
    ctx.http().send(api_get("/x")).await.unwrap();
    assert_eq!(
        tk.transport.sent_to(API)[0].header("authorization"),
        Some("Bearer tok-for-api")
    );
}

#[tokio::test]
async fn a_replaced_secret_never_gets_the_old_token() {
    let (tk, ctx) = with_ctx("exchange.oauth", GRANTED).await;
    tk.transport.queue(
        AUTH,
        vec![
            token_reply("tok-account-a", None),
            token_reply("tok-account-b", None),
        ],
    );
    ctx.http().send(api_get("/x")).await.unwrap();
    // The account was removed and another key stored under the same id.
    tk.secrets
        .insert("exchange/7/passphrase", b"rt-another-grant-555");
    ctx.http().send(api_get("/x")).await.unwrap();
    let to_api = tk.transport.sent_to(API);
    assert_eq!(
        to_api[0].header("authorization"),
        Some("Bearer tok-account-a")
    );
    assert_eq!(
        to_api[1].header("authorization"),
        Some("Bearer tok-account-b")
    );
    assert_eq!(
        tk.transport.sent_to(AUTH)[1].json()["refresh_token"],
        "rt-another-grant-555"
    );
}
