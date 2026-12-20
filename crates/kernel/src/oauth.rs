//! OAuth 2.0 refresh-token grants (RFC 6749 §6): the kernel trades a stored refresh token for short-lived access
//! tokens and attaches them as `Authorization: Bearer`. The plugin names the grant ([`OAuth2Grant`]: the token
//! endpoint, which stored secrets are the refresh token and the client secret, the scope to ask for) and never sees
//! the refresh token, the client secret or an access token.
//!
//! - Attaching: [`crate::SecretPlacement::OAuth2Bearer`] on an [`crate::EgressRequest`]. Access tokens are cached per
//!   plugin, grant and secret (by a SHA-256 of them; the cache holds no refresh token) until shortly before they
//!   expire. A 401 answer drops the cached token, and a GET is tried once more with a new one.
//! - Checking what a grant may do: [`crate::VaultHandle::oauth2_scopes`] (the scopes a fresh token carries, from
//!   the token answer's `scope` or the access token's `scope` / `scp` claim) and [`crate::VaultHandle::oauth2_probe`]
//!   (asks for a token with one scope and reports whether the server gave it; the token is dropped unused). Only
//!   scope names leave the kernel.
//!
//! The token endpoint is egress like any other: https, a manifest `net:` host, public addresses only, audited.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::Method;
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

use crate::ctx::{lock, Ctx};
use crate::error::{KernelError, Result};
use crate::vault::{SecretBytes, SecretRef};

/// How a token request's body is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TokenBody {
    /// `application/x-www-form-urlencoded`, as RFC 6749 has it.
    #[default]
    Form,
    /// A JSON object (tastytrade, among others).
    Json,
}

/// A refresh-token grant: how to turn the refresh token behind the request's [`SecretRef`] into access tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuth2Grant {
    /// The token endpoint: https, on a manifest `net:` host.
    pub token_url: String,
    /// The client secret, when the endpoint wants one (needs the same permission as the refresh token's scope).
    pub client_secret: Option<SecretRef>,
    /// The client id, when the endpoint wants one. Not a secret.
    pub client_id: Option<String>,
    /// Space-separated scopes to ask for, a subset of the grant's (RFC 6749 §6); `None` asks for the grant's own.
    pub scope: Option<String>,
    pub body: TokenBody,
    /// Headers of the token request (a `User-Agent` some services insist on). Not secret.
    pub headers: Vec<(String, String)>,
}

impl OAuth2Grant {
    pub fn new(token_url: impl Into<String>) -> OAuth2Grant {
        OAuth2Grant {
            token_url: token_url.into(),
            client_secret: None,
            client_id: None,
            scope: None,
            body: TokenBody::Form,
            headers: Vec::new(),
        }
    }
}

/// What a fresh access token of a grant may do, as far as the server says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuth2Scopes {
    /// The scopes the token was issued with: the token answer's `scope` (RFC 6749 §5.1) or else the access
    /// token's `scope` / `scp` claim when it is a JWT (RFC 9068). `None` when the server says neither.
    pub scopes: Option<Vec<String>>,
    /// Seconds the token is valid for, when the answer says.
    pub expires_in: Option<i64>,
}

/// The answer to asking for a token with one scope ([`crate::VaultHandle::oauth2_probe`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeProbe {
    /// The server issued a token (dropped unused); the scopes it carries, when the server says (a server that
    /// ignores a narrower request gives the grant's own).
    Granted { scopes: Option<Vec<String>> },
    /// The server refused with an OAuth error code (`invalid_scope` when the grant lacks the scope; RFC 6749 §5.2).
    Refused { error: String },
    /// Neither: another status or an answer that is not an OAuth one.
    Unclear { status: u16 },
}

/// A cached access token.
struct Cached {
    token: SecretBytes,
    until: Instant,
}

/// Access tokens by (plugin, grant, secrets) digest. Lives in the kernel.
#[derive(Default)]
pub(crate) struct TokenCache(Mutex<HashMap<[u8; 32], Cached>>);

impl TokenCache {
    fn get(&self, key: &[u8; 32]) -> Option<SecretBytes> {
        let mut m = lock(&self.0);
        let now = Instant::now();
        m.retain(|_, c| c.until > now);
        m.get(key)
            .map(|c| SecretBytes::new(c.token.expose().to_vec()))
    }

    fn put(&self, key: [u8; 32], token: &SecretBytes, ttl: Duration) {
        lock(&self.0).insert(
            key,
            Cached {
                token: SecretBytes::new(token.expose().to_vec()),
                until: Instant::now() + ttl,
            },
        );
    }

    pub(crate) fn evict(&self, key: &[u8; 32]) {
        lock(&self.0).remove(key);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        lock(&self.0).len()
    }
}

/// Tokens are used until this long before they expire.
const MARGIN: Duration = Duration::from_secs(60);
/// When the answer does not say how long a token lasts.
const DEFAULT_TTL: Duration = Duration::from_secs(15 * 60);
/// Never kept longer than this, whatever the answer says.
const MAX_TTL: Duration = Duration::from_secs(12 * 3600);

/// The secrets of one grant, loaded and permission-checked.
pub(crate) struct Loaded {
    pub refresh: SecretBytes,
    pub client_secret: Option<SecretBytes>,
    /// Audit labels of the secrets' uses.
    pub used: Vec<String>,
}

impl Loaded {
    /// Every secret involved, for scrubbing answers and errors.
    pub fn all(&self) -> Vec<&SecretBytes> {
        let mut v = vec![&self.refresh];
        v.extend(self.client_secret.as_ref());
        v
    }
}

/// Loads the refresh token behind `r` and the grant's client secret, after their permission checks.
pub(crate) async fn load(ctx: &Ctx, r: &SecretRef, grant: &OAuth2Grant) -> Result<Loaded> {
    let (refresh, label) = crate::secret_use::load_for(ctx, r).await?;
    let mut used = vec![label];
    let client_secret = match &grant.client_secret {
        Some(c) => {
            let (s, l) = crate::secret_use::load_for(ctx, c).await?;
            if !used.contains(&l) {
                used.push(l);
            }
            Some(s)
        }
        None => None,
    };
    Ok(Loaded {
        refresh,
        client_secret,
        used,
    })
}

/// The cache key: plugin, token endpoint, client id, scope and the secrets themselves (so a replaced key never
/// gets another key's token), hashed.
pub(crate) fn cache_key(ctx: &Ctx, grant: &OAuth2Grant, l: &Loaded) -> [u8; 32] {
    let mut h = Sha256::new();
    for part in [
        ctx.id().as_bytes(),
        grant.token_url.as_bytes(),
        grant.client_id.as_deref().unwrap_or("").as_bytes(),
        grant.scope.as_deref().unwrap_or("").as_bytes(),
        l.refresh.expose(),
        l.client_secret.as_ref().map_or(&[][..], |s| s.expose()),
    ] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part);
    }
    h.finalize().into()
}

/// The body of a refresh request, in one buffer sized up front (no reallocation leaves a partial copy behind),
/// wiped when dropped.
fn token_body(
    grant: &OAuth2Grant,
    scope: Option<&str>,
    refresh: &str,
    client_secret: Option<&str>,
) -> Result<Zeroizing<Vec<u8>>> {
    let mut fields: Vec<(&str, &str)> =
        vec![("grant_type", "refresh_token"), ("refresh_token", refresh)];
    if let Some(s) = client_secret {
        fields.push(("client_secret", s));
    }
    if let Some(id) = grant.client_id.as_deref() {
        fields.push(("client_id", id));
    }
    if let Some(s) = scope {
        fields.push(("scope", s));
    }
    // Room for every byte escaped (JSON \u00XX, form %XX) and the punctuation.
    let cap: usize = fields
        .iter()
        .map(|(k, v)| 6 * (k.len() + v.len()) + 8)
        .sum::<usize>()
        + 2;
    let mut out = Zeroizing::new(Vec::with_capacity(cap));
    match grant.body {
        TokenBody::Json => {
            out.push(b'{');
            for (i, (k, v)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, k)?;
                out.push(b':');
                serde_json::to_writer(&mut *out, v)?;
            }
            out.push(b'}');
        }
        TokenBody::Form => {
            for (i, (k, v)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(b'&');
                }
                for (j, part) in [k, v].into_iter().enumerate() {
                    if j == 1 {
                        out.push(b'=');
                    }
                    for b in part.bytes() {
                        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                            out.push(b);
                        } else {
                            const HEX: &[u8; 16] = b"0123456789ABCDEF";
                            out.extend_from_slice(&[
                                b'%',
                                HEX[(b >> 4) as usize],
                                HEX[(b & 15) as usize],
                            ]);
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

/// A token endpoint's answer, as the kernel keeps it.
pub(crate) struct TokenAnswer {
    pub status: u16,
    pub token: Option<SecretBytes>,
    pub expires_in: Option<i64>,
    /// The answer's `scope`.
    pub scope: Option<String>,
    /// The answer's OAuth `error` code.
    pub error: Option<String>,
}

fn text(s: &SecretBytes) -> Result<&str> {
    std::str::from_utf8(s.expose())
        .map(str::trim)
        .map_err(|_| KernelError::Unavailable("the secret is not text".into()).into())
}

/// Asks the token endpoint for an access token (`scope` overrides the grant's). Audits the endpoint's host and the
/// secrets' uses; errors never quote a secret.
pub(crate) async fn request(
    ctx: &Ctx,
    grant: &OAuth2Grant,
    l: &Loaded,
    scope: Option<&str>,
) -> Result<TokenAnswer> {
    let body = token_body(
        grant,
        scope,
        text(&l.refresh)?,
        l.client_secret.as_ref().map(text).transpose()?,
    )?;
    let mut headers = HeaderMap::new();
    for (name, value) in &grant.headers {
        let lname = name.to_ascii_lowercase();
        if crate::egress::FORBIDDEN_HEADERS.contains(&lname.as_str())
            || lname == "authorization"
            || lname == "content-type"
        {
            return Err(KernelError::EgressRefused(format!("header {name} may not be set")).into());
        }
        headers.append(
            HeaderName::from_bytes(lname.as_bytes())
                .map_err(|_| KernelError::EgressRefused("bad header".into()))?,
            HeaderValue::from_str(value)
                .map_err(|_| KernelError::EgressRefused("bad header value".into()))?,
        );
    }
    headers.insert(
        reqwest::header::CONTENT_TYPE,
        HeaderValue::from_static(match grant.body {
            TokenBody::Json => "application/json",
            TokenBody::Form => "application/x-www-form-urlencoded",
        }),
    );
    headers.insert(
        reqwest::header::ACCEPT,
        HeaderValue::from_static("application/json"),
    );
    let resp = ctx
        .http()
        .send_wire(
            Method::POST,
            &grant.token_url,
            headers,
            Some(body),
            &l.used,
            &l.all(),
        )
        .await?;
    let mut raw = resp.body.to_vec();
    let parsed: Option<serde_json::Map<String, serde_json::Value>> =
        serde_json::from_slice(&raw).ok();
    raw.zeroize();
    let Some(mut obj) = parsed else {
        return Ok(TokenAnswer {
            status: resp.status,
            token: None,
            expires_in: None,
            scope: None,
            error: None,
        });
    };
    let token = match obj.remove("access_token") {
        Some(serde_json::Value::String(mut s)) => {
            let t = SecretBytes::new(s.as_bytes().to_vec());
            s.zeroize();
            (!t.expose().is_empty()).then_some(t)
        }
        _ => None,
    };
    let scrub = |s: &str| {
        l.all().iter().fold(s.to_string(), |m, x| {
            crate::secret_use::scrub(&m, x.expose())
        })
    };
    let str_of = |v: Option<&serde_json::Value>| v.and_then(|v| v.as_str()).map(scrub);
    let answer = TokenAnswer {
        status: resp.status,
        expires_in: obj.get("expires_in").and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        }),
        scope: str_of(obj.get("scope")),
        error: str_of(obj.get("error")).or_else(|| {
            // Some services wrap errors: {"error": {"code": …}}.
            obj.get("error")
                .and_then(|e| e.get("code"))
                .and_then(|c| c.as_str())
                .map(scrub)
        }),
        token: if (200..300).contains(&resp.status) {
            token
        } else {
            None
        },
    };
    Ok(answer)
}

/// Why a token request failed, without quoting the answer (it could echo a secret).
fn failed(a: &TokenAnswer) -> anyhow::Error {
    KernelError::Unavailable(match &a.error {
        Some(e) => format!(
            "the token endpoint refused the grant: HTTP {} {e}",
            a.status
        ),
        None => format!("the token endpoint gave no access token: HTTP {}", a.status),
    })
    .into()
}

/// An access token for the grant: cached, or a new one. Returns the token and its cache key.
pub(crate) async fn access_token(
    ctx: &Ctx,
    grant: &OAuth2Grant,
    l: &Loaded,
) -> Result<(SecretBytes, [u8; 32])> {
    let key = cache_key(ctx, grant, l);
    let k = ctx.kernel()?;
    if let Some(t) = k.oauth.get(&key) {
        return Ok((t, key));
    }
    let a = request(ctx, grant, l, grant.scope.as_deref()).await?;
    let Some(token) = a.token else {
        return Err(failed(&a));
    };
    let ttl = a
        .expires_in
        .filter(|s| *s > 0)
        .map(|s| Duration::from_secs(s as u64))
        .unwrap_or(DEFAULT_TTL)
        .min(MAX_TTL);
    if ttl > MARGIN {
        k.oauth.put(key, &token, ttl - MARGIN);
    }
    Ok((token, key))
}

/// Scope names of a token answer: its `scope`, else the access token's JWT `scope` (space-separated) or `scp`
/// (a list or a string) claim. The claims are read, not verified: the token came straight from the endpoint.
pub(crate) fn scopes_of(
    answer_scope: Option<&str>,
    token: Option<&SecretBytes>,
) -> Option<Vec<String>> {
    let split = |s: &str| -> Vec<String> { s.split_whitespace().map(str::to_string).collect() };
    if let Some(s) = answer_scope {
        return Some(split(s));
    }
    let token = std::str::from_utf8(token?.expose()).ok()?;
    let mut parts = token.split('.');
    let (_, payload, _) = (parts.next()?, parts.next()?, parts.next()?);
    use base64::Engine as _;
    let bytes = Zeroizing::new(
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload.trim_end_matches('='))
            .ok()?,
    );
    let claims: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    for name in ["scope", "scp"] {
        match claims.get(name) {
            Some(serde_json::Value::String(s)) => return Some(split(s)),
            Some(serde_json::Value::Array(a)) => {
                return Some(
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .flat_map(&split)
                        .collect(),
                )
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(body: TokenBody) -> OAuth2Grant {
        OAuth2Grant {
            client_id: Some("app 1".into()),
            scope: Some("read".into()),
            body,
            ..OAuth2Grant::new("https://auth.example.com/token")
        }
    }

    #[test]
    fn token_bodies_are_encoded_and_sized_up_front() {
        let b = token_body(&grant(TokenBody::Json), Some("read"), "r\"t", Some("cs")).unwrap();
        let cap = [
            ("grant_type", "refresh_token"),
            ("refresh_token", "r\"t"),
            ("client_secret", "cs"),
            ("client_id", "app 1"),
            ("scope", "read"),
        ]
        .iter()
        .map(|(k, v)| 6 * (k.len() + v.len()) + 8)
        .sum::<usize>()
            + 2;
        assert_eq!(
            b.capacity(),
            cap,
            "sized up front: never grew (and freed) a buffer holding the secret"
        );
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"grant_type": "refresh_token", "refresh_token": "r\"t", "client_secret": "cs", "client_id": "app 1", "scope": "read"})
        );
        let b = token_body(&grant(TokenBody::Form), None, "a/b c", None).unwrap();
        assert_eq!(
            std::str::from_utf8(&b).unwrap(),
            "grant_type=refresh_token&refresh_token=a%2Fb%20c&client_id=app%201"
        );
    }

    fn jwt(claims: serde_json::Value) -> SecretBytes {
        use base64::Engine as _;
        let e = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
        SecretBytes::new(
            format!(
                "{}.{}.sig",
                e(br#"{"alg":"none"}"#),
                e(claims.to_string().as_bytes())
            )
            .into_bytes(),
        )
    }

    #[test]
    fn scopes_come_from_the_answer_or_the_token() {
        assert_eq!(
            scopes_of(Some("read trade"), None),
            Some(vec!["read".to_string(), "trade".to_string()])
        );
        let t = jwt(serde_json::json!({"sub": "x", "scope": "read openid"}));
        assert_eq!(
            scopes_of(None, Some(&t)),
            Some(vec!["read".to_string(), "openid".to_string()])
        );
        let t = jwt(serde_json::json!({"scp": ["read", "trade"]}));
        assert_eq!(
            scopes_of(None, Some(&t)),
            Some(vec!["read".to_string(), "trade".to_string()])
        );
        assert_eq!(
            scopes_of(None, Some(&jwt(serde_json::json!({"sub": 1})))),
            None
        );
        assert_eq!(
            scopes_of(None, Some(&SecretBytes::new(b"opaque".to_vec()))),
            None
        );
        assert_eq!(scopes_of(None, None), None);
    }

    #[test]
    fn the_cache_forgets_expired_and_evicted_tokens() {
        let c = TokenCache::default();
        let t = SecretBytes::new(b"tok".to_vec());
        c.put([1; 32], &t, Duration::from_secs(60));
        c.put([2; 32], &t, Duration::ZERO);
        assert_eq!(c.get(&[1; 32]).unwrap().expose(), b"tok");
        assert!(c.get(&[2; 32]).is_none());
        assert_eq!(c.len(), 1);
        c.evict(&[1; 32]);
        assert!(c.get(&[1; 32]).is_none());
    }
}
