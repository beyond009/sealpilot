//! Live HTTP mounting: `/api/p/<id>/…` behind the session check, `/hook/<id>/…` behind hook limits.
//!
//! The kernel's router dispatches through a map of per-plugin routers, so plugin routes appear and disappear
//! at run time without rebuilding the app's router.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock, Weak};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use http_body_util::{BodyExt, Limited};
use rand::TryRng;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use tokio::time::Instant;
use tower::ServiceExt;

use crate::error::{KernelError, Result};
use crate::kernel::Kernel;
use crate::permissions::RouteKind;

/// Checks the owner's session for `/api/p/*`. The app supplies the real cookie check.
#[async_trait]
pub trait AuthCheck: Send + Sync + 'static {
    async fn check(&self, parts: &axum::http::request::Parts) -> bool;
}

/// Refuses every request (the default, so a kernel without an auth check exposes nothing).
pub struct DenyAll;
#[async_trait]
impl AuthCheck for DenyAll {
    async fn check(&self, _: &axum::http::request::Parts) -> bool {
        false
    }
}

/// Accepts every request. For tests and local tools only.
pub struct AllowAll;
#[async_trait]
impl AuthCheck for AllowAll {
    async fn check(&self, _: &axum::http::request::Parts) -> bool {
        true
    }
}

/// Limits the kernel enforces on a plugin's public hooks. When a plugin mounts several hook routers, the
/// strictest values apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookLimits {
    /// Largest request body, bytes (413 above it).
    pub max_body: usize,
    /// Requests per rolling hour (429 above it).
    pub per_hour: u32,
    /// Require the plugin's hook token (401 without it). The token is sent as `Authorization: Bearer <token>`,
    /// or as a `token` query parameter for senders that cannot set headers. Without it the plugin authenticates
    /// callers itself and sees their `Authorization` header and query unchanged.
    pub require_token: bool,
}

impl Default for HookLimits {
    fn default() -> Self {
        HookLimits {
            max_body: 64 << 10,
            per_hour: 120,
            require_token: true,
        }
    }
}

impl HookLimits {
    fn strictest(a: HookLimits, b: HookLimits) -> HookLimits {
        HookLimits {
            max_body: a.max_body.min(b.max_body),
            per_hour: a.per_hour.min(b.per_hour),
            require_token: a.require_token || b.require_token,
        }
    }
}

type Part = (u64, Router, HookLimits);

struct Mounted {
    parts: Vec<Part>,
    merged: Router,
    limits: HookLimits,
}

fn merge(parts: &[Part]) -> Result<(Router, HookLimits), KernelError> {
    let limits = parts
        .iter()
        .map(|p| p.2)
        .reduce(HookLimits::strictest)
        .unwrap_or_default();
    // axum panics on overlapping routes; turn that into an error for the plugin.
    catch_unwind(AssertUnwindSafe(|| {
        parts
            .iter()
            .fold(Router::new(), |acc, (_, r, _)| acc.merge(r.clone()))
    }))
    .map(|r| (r, limits))
    .map_err(|_| {
        KernelError::Conflict("the routes overlap routes this plugin already mounted".into())
    })
}

fn read<T>(l: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(|p| p.into_inner())
}
fn write<T>(l: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(|p| p.into_inner())
}

#[derive(Default)]
pub(crate) struct Mounts {
    api: RwLock<HashMap<String, Mounted>>,
    hooks: RwLock<HashMap<String, Mounted>>,
    tokens: RwLock<HashMap<String, [u8; 32]>>,
    rate: Mutex<HashMap<String, VecDeque<Instant>>>,
    next: AtomicU64,
}

impl Mounts {
    fn table(&self, kind: RouteKind) -> &RwLock<HashMap<String, Mounted>> {
        match kind {
            RouteKind::Api => &self.api,
            RouteKind::Hook => &self.hooks,
        }
    }

    pub(crate) fn mount(
        &self,
        kind: RouteKind,
        plugin: &str,
        r: Router,
        limits: HookLimits,
    ) -> Result<u64> {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let mut table = write(self.table(kind));
        let mut parts = table
            .get(plugin)
            .map(|m| m.parts.clone())
            .unwrap_or_default();
        parts.push((id, r, limits));
        let (merged, limits) = merge(&parts)?;
        table.insert(
            plugin.to_string(),
            Mounted {
                parts,
                merged,
                limits,
            },
        );
        Ok(id)
    }

    pub(crate) fn unmount(&self, kind: RouteKind, plugin: &str, id: u64) {
        let mut table = write(self.table(kind));
        let Some(m) = table.get(plugin) else { return };
        let parts: Vec<Part> = m.parts.iter().filter(|p| p.0 != id).cloned().collect();
        if parts.is_empty() {
            table.remove(plugin);
            return;
        }
        match merge(&parts) {
            Ok((merged, limits)) => {
                table.insert(
                    plugin.to_string(),
                    Mounted {
                        parts,
                        merged,
                        limits,
                    },
                );
            }
            Err(_) => {
                // Removing a router cannot create an overlap; drop everything if it somehow does.
                table.remove(plugin);
            }
        }
    }

    pub(crate) fn count(&self, plugin: &str) -> (usize, usize) {
        let n = |t: &RwLock<HashMap<String, Mounted>>| {
            read(t).get(plugin).map(|m| m.parts.len()).unwrap_or(0)
        };
        (n(&self.api), n(&self.hooks))
    }

    pub(crate) async fn load_tokens(&self, pool: &SqlitePool) -> Result<()> {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT plugin, token_sha256 FROM kernel_hook_token")
                .fetch_all(pool)
                .await?;
        let mut tokens = write(&self.tokens);
        for (plugin, hash) in rows {
            if let Ok(bytes) = hex::decode(&hash) {
                if let Ok(arr) = <[u8; 32]>::try_from(bytes.as_slice()) {
                    tokens.insert(plugin, arr);
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn rotate_token(&self, pool: &SqlitePool, plugin: &str) -> Result<String> {
        let mut raw = [0u8; 32];
        rand::rngs::SysRng.try_fill_bytes(&mut raw).expect("os rng");
        let token = hex::encode(raw);
        let hash: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        sqlx::query(
            "INSERT INTO kernel_hook_token (plugin, token_sha256, created_at) VALUES (?, ?, ?) \
             ON CONFLICT(plugin) DO UPDATE SET token_sha256 = excluded.token_sha256, created_at = excluded.created_at",
        )
        .bind(plugin)
        .bind(hex::encode(hash))
        .bind(chrono::Utc::now().timestamp_millis())
        .execute(pool)
        .await?;
        write(&self.tokens).insert(plugin.to_string(), hash);
        Ok(token)
    }

    pub(crate) async fn clear_token(&self, pool: &SqlitePool, plugin: &str) -> Result<()> {
        sqlx::query("DELETE FROM kernel_hook_token WHERE plugin = ?")
            .bind(plugin)
            .execute(pool)
            .await?;
        self.forget_token(plugin);
        Ok(())
    }

    pub(crate) fn has_token(&self, plugin: &str) -> bool {
        read(&self.tokens).contains_key(plugin)
    }

    pub(crate) fn forget_token(&self, plugin: &str) {
        write(&self.tokens).remove(plugin);
    }

    fn token_ok(&self, plugin: &str, presented: Option<&str>) -> bool {
        let Some(presented) = presented else {
            return false;
        };
        let Some(want) = read(&self.tokens).get(plugin).copied() else {
            return false;
        };
        let got: [u8; 32] = Sha256::digest(presented.as_bytes()).into();
        // Constant-time compare of the digests.
        got.iter()
            .zip(want.iter())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
    }

    /// Counts a request against the plugin's hourly budget. False when the budget is spent.
    fn take_rate(&self, plugin: &str, per_hour: u32) -> bool {
        let now = Instant::now();
        let hour = Duration::from_secs(3600);
        let mut rate = self.rate.lock().unwrap_or_else(|p| p.into_inner());
        let q = rate.entry(plugin.to_string()).or_default();
        while q.front().is_some_and(|t| now.duration_since(*t) >= hour) {
            q.pop_front();
        }
        if q.len() >= per_hour as usize {
            return false;
        }
        q.push_back(now);
        true
    }
}

fn status(code: StatusCode, msg: &'static str) -> Response {
    (code, msg).into_response()
}

/// Splits `/<id>/rest?query` (after the `/api/p` or `/hook` prefix was stripped) into id and the URI to hand the
/// plugin router.
fn split(uri: &Uri) -> Option<(String, Uri)> {
    let path = uri.path().trim_start_matches('/');
    let (id, rest) = match path.find('/') {
        Some(i) => (&path[..i], &path[i..]),
        None => (path, "/"),
    };
    if id.is_empty() {
        return None;
    }
    let pq = match uri.query() {
        Some(q) => format!("{rest}?{q}"),
        None => rest.to_string(),
    };
    Some((
        id.to_string(),
        Uri::builder().path_and_query(pq).build().ok()?,
    ))
}

/// Headers a plugin route never sees: the owner's session and the hook token. (A hook mounted without the
/// kernel's token keeps `Authorization`: the owner's session is never sent that way.)
fn strip_credentials(parts: &mut axum::http::request::Parts) {
    parts.headers.remove(header::COOKIE);
    parts.headers.remove(header::AUTHORIZATION);
}

async fn dispatch_api(kernel: Weak<Kernel>, req: Request) -> Response {
    let Some(k) = kernel.upgrade() else {
        return status(StatusCode::SERVICE_UNAVAILABLE, "kernel stopped");
    };
    let (mut parts, body) = req.into_parts();
    if !k.auth.check(&parts).await {
        return status(StatusCode::UNAUTHORIZED, "sign in first");
    }
    let Some((id, uri)) = split(&parts.uri) else {
        return status(StatusCode::NOT_FOUND, "no plugin");
    };
    let Some(router) = read(&k.mounts.api).get(&id).map(|m| m.merged.clone()) else {
        return status(StatusCode::NOT_FOUND, "no such plugin route");
    };
    drop(k);
    parts.uri = uri;
    strip_credentials(&mut parts);
    match router.oneshot(Request::from_parts(parts, body)).await {
        Ok(r) => r,
        Err(e) => match e {},
    }
}

fn presented_token(parts: &axum::http::request::Parts) -> Option<String> {
    if let Some(v) = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(t) = v
            .strip_prefix("Bearer ")
            .or_else(|| v.strip_prefix("bearer "))
        {
            return Some(t.trim().to_string());
        }
    }
    parts
        .uri
        .query()?
        .split('&')
        .find_map(|kv| kv.strip_prefix("token=").map(str::to_string))
}

async fn dispatch_hook(kernel: Weak<Kernel>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let Some((id, uri)) = split(&parts.uri) else {
        return status(StatusCode::NOT_FOUND, "no plugin");
    };
    hook_inner(kernel, id, uri, Request::from_parts(parts, body), true).await
}

/// [`Kernel::call_hook`]: the app already authenticated the caller.
pub(crate) async fn call_hook(kernel: Weak<Kernel>, id: &str, req: Request) -> Response {
    let uri = req.uri().clone();
    hook_inner(kernel, id.to_string(), uri, req, false).await
}

async fn hook_inner(
    kernel: Weak<Kernel>,
    id: String,
    uri: Uri,
    req: Request,
    check_token: bool,
) -> Response {
    let Some(k) = kernel.upgrade() else {
        return status(StatusCode::SERVICE_UNAVAILABLE, "kernel stopped");
    };
    let (mut parts, body) = req.into_parts();
    let Some((router, limits)) = read(&k.mounts.hooks)
        .get(&id)
        .map(|m| (m.merged.clone(), m.limits))
    else {
        return status(StatusCode::NOT_FOUND, "no such hook");
    };
    if check_token
        && limits.require_token
        && !k.mounts.token_ok(&id, presented_token(&parts).as_deref())
    {
        return status(StatusCode::UNAUTHORIZED, "bad or missing hook token");
    }
    if !k.mounts.take_rate(&id, limits.per_hour) {
        let mut r = status(StatusCode::TOO_MANY_REQUESTS, "hook rate limit");
        r.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("3600"));
        return r;
    }
    drop(k);
    let declared = parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > limits.max_body as u64) {
        return status(StatusCode::PAYLOAD_TOO_LARGE, "body too large");
    }
    let bytes = match Limited::new(body, limits.max_body).collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => return status(StatusCode::PAYLOAD_TOO_LARGE, "body too large"),
    };
    // Drop the token from the query too, so the plugin never sees it. A hook that does not use the kernel's
    // token gets its own `Authorization` header and query as sent: it authenticates the caller itself.
    let uri = match uri.query() {
        Some(q) if limits.require_token && q.split('&').any(|kv| kv.starts_with("token=")) => {
            let kept: Vec<&str> = q
                .split('&')
                .filter(|kv| !kv.starts_with("token="))
                .collect();
            let pq = if kept.is_empty() {
                uri.path().to_string()
            } else {
                format!("{}?{}", uri.path(), kept.join("&"))
            };
            Uri::builder().path_and_query(pq).build().unwrap_or(uri)
        }
        _ => uri,
    };
    parts.uri = uri;
    if limits.require_token {
        strip_credentials(&mut parts);
    } else {
        parts.headers.remove(header::COOKIE);
    }
    match router
        .oneshot(Request::from_parts(parts, Body::from(bytes)))
        .await
    {
        Ok(r) => r,
        Err(e) => match e {},
    }
}

pub(crate) fn router(kernel: Weak<Kernel>) -> Router {
    let k1 = kernel.clone();
    let api = tower::service_fn(move |req: Request| {
        let k = k1.clone();
        async move { Ok::<_, Infallible>(dispatch_api(k, req).await) }
    });
    let hook = tower::service_fn(move |req: Request| {
        let k = kernel.clone();
        async move { Ok::<_, Infallible>(dispatch_hook(k, req).await) }
    });
    Router::new()
        .nest_service("/api/p", api)
        .nest_service("/hook", hook)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_paths() {
        let (id, uri) = split(&"/acme.x/status?a=1".parse().unwrap()).unwrap();
        assert_eq!(id, "acme.x");
        assert_eq!(uri.to_string(), "/status?a=1");
        let (id, uri) = split(&"/acme.x".parse().unwrap()).unwrap();
        assert_eq!((id.as_str(), uri.path()), ("acme.x", "/"));
        assert!(split(&"/".parse().unwrap()).is_none());
    }

    #[test]
    fn rate_window() {
        let m = Mounts::default();
        assert!(m.take_rate("a.b", 2));
        assert!(m.take_rate("a.b", 2));
        assert!(!m.take_rate("a.b", 2));
        assert!(m.take_rate("a.c", 2));
    }

    #[test]
    fn overlapping_mounts_are_refused() {
        let m = Mounts::default();
        let r = || Router::new().route("/x", axum::routing::get(|| async { "x" }));
        let a = m
            .mount(RouteKind::Api, "a.b", r(), HookLimits::default())
            .unwrap();
        assert!(m
            .mount(RouteKind::Api, "a.b", r(), HookLimits::default())
            .is_err());
        assert_eq!(m.count("a.b"), (1, 0));
        m.unmount(RouteKind::Api, "a.b", a);
        assert_eq!(m.count("a.b"), (0, 0));
    }
}
