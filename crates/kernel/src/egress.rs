//! HTTPS egress for plugins: manifest hosts only, public IPs only, connecting to the address that was checked.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use async_trait::async_trait;
use bytes::Bytes;
use reqwest::header::{HeaderName, HeaderValue};
use reqwest::{Method, Url};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::ctx::Ctx;
use crate::error::{KernelError, Result};
use crate::permissions::Permission;
use crate::transport::WireRequest;
use crate::vault::SecretRef;
use zeroize::{Zeroize, Zeroizing};

/// Resolves host names. The default uses the system resolver; tests use a fake.
#[async_trait]
pub trait Resolver: Send + Sync + 'static {
    async fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>>;
}

pub struct SystemResolver;

#[async_trait]
impl Resolver for SystemResolver {
    async fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(tokio::net::lookup_host((host, port)).await?.collect())
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(o[0] == 0                                   // "this network", 0.0.0.0/8
        || ip.is_loopback()                       // 127/8
        || ip.is_private()                        // 10/8, 172.16/12, 192.168/16
        || ip.is_link_local()                     // 169.254/16
        || ip.is_multicast()                      // 224/4
        || ip.is_broadcast()
        || ip.is_documentation()                  // 192.0.2/24, 198.51.100/24, 203.0.113/24
        || (o[0] == 100 && (o[1] & 0xc0) == 64)   // CGNAT 100.64/10
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // IETF protocol assignments 192.0.0/24
        || (o[0] == 198 && (o[1] & 0xfe) == 18)   // benchmarking 198.18/15
        || o[0] >= 240) // reserved 240/4
}

/// Is `ip` a public unicast address? Private, loopback, link-local, multicast, CGNAT, documentation and
/// reserved ranges are refused, as are IPv6 forms that embed such an IPv4 address.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => public_v6(v6),
    }
}

fn public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return public_v4(v4);
    }
    let s = ip.segments();
    let embedded = |hi: u16, lo: u16| Ipv4Addr::from(((hi as u32) << 16) | lo as u32);
    // NAT64 64:ff9b::/96 and 6to4 2002::/16 carry an IPv4 address.
    if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0] {
        return public_v4(embedded(s[6], s[7]));
    }
    if s[0] == 0x2002 {
        return public_v4(embedded(s[1], s[2]));
    }
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()                        // ff00::/8
        || s[0..6] == [0, 0, 0, 0, 0, 0]           // IPv4-compatible ::/96 (deprecated)
        || (s[0] & 0xfe00) == 0xfc00                // unique local fc00::/7
        || (s[0] & 0xffc0) == 0xfe80                // link-local fe80::/10
        || (s[0] & 0xffc0) == 0xfec0                // site-local fec0::/10
        || (s[0] == 0x2001 && s[1] == 0x0db8)       // documentation
        || (s[0] == 0x0100 && s[1..4] == [0, 0, 0]) // discard 100::/64
        || (s[0] == 0x2001 && s[1] < 0x0200)) // IETF assignments 2001::/23, Teredo included
}

/// Where the kernel puts an attached secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretPlacement {
    /// `Authorization: Bearer <secret>`.
    Bearer,
    /// A header of this name.
    Header(String),
    /// The secret is the whole URL (a webhook URL). [`EgressRequest::url`] must be empty; the URL is checked
    /// like any other (https, a manifest host, public addresses), and errors never quote it.
    Url,
    /// [`SECRET_PLACEHOLDER`] in the URL path is replaced by the percent-encoded secret, as in Telegram's
    /// `https://api.telegram.org/bot{secret}/sendMessage`. The host is fixed before the secret goes in.
    PathSegment,
    /// The body is a JSON object; the kernel sets this top-level field to the secret, as a string.
    JsonField(String),
    /// Web Push: the secret is a browser's push subscription and `vapid` the server's key; the body is the
    /// plaintext payload and [`EgressRequest::url`] must be empty. The kernel encrypts the payload, signs the
    /// VAPID token and posts to the subscription's endpoint, which must be a manifest host.
    WebPush { vapid: SecretRef, contact: String },
    /// OAuth 2.0: the secret is a refresh token; the kernel trades it at the grant's token endpoint for an access
    /// token (cached until shortly before it expires) and sends `Authorization: Bearer <access token>`. The plugin
    /// sees none of the three. A 401 drops the cached token and a GET is sent once more with a new one. See
    /// [`crate::oauth`].
    OAuth2Bearer(Box<crate::oauth::OAuth2Grant>),
}

/// The placeholder [`SecretPlacement::PathSegment`] replaces.
pub const SECRET_PLACEHOLDER: &str = "{secret}";

/// Characters escaped when a secret goes into a URL path segment.
const PATH_SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}')
    .add(b'\\')
    .add(b'^')
    .add(b'|')
    .add(b'[')
    .add(b']');

/// Puts `secret` where the template's path has [`SECRET_PLACEHOLDER`] (once, in the path only).
fn place_in_path(template: &str, secret: &str) -> Result<String> {
    let mut url =
        Url::parse(template).map_err(|e| KernelError::EgressRefused(format!("bad URL: {e}")))?;
    let enc = "%7Bsecret%7D";
    let in_rest = url
        .query()
        .is_some_and(|q| q.contains(enc) || q.contains(SECRET_PLACEHOLDER))
        || url.fragment().is_some();
    if in_rest || url.path().matches(enc).count() != 1 {
        return Err(KernelError::EgressRefused(
            "the URL path must hold the secret placeholder exactly once".into(),
        )
        .into());
    }
    let seg = percent_encoding::utf8_percent_encode(secret.trim(), PATH_SEGMENT).to_string();
    let path = url.path().replacen(enc, &seg, 1);
    url.set_path(&path);
    Ok(url.to_string())
}

fn sensitive(name: &str, value: &[u8]) -> Result<(HeaderName, HeaderValue)> {
    let n = HeaderName::from_bytes(name.to_ascii_lowercase().as_bytes())
        .map_err(|_| KernelError::EgressRefused("bad header".into()))?;
    let mut v = HeaderValue::from_bytes(value)
        .map_err(|_| KernelError::Unavailable("bad secret".into()))?;
    v.set_sensitive(true);
    Ok((n, v))
}

/// An outgoing request.
#[derive(Debug, Clone)]
pub struct EgressRequest {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// A secret the kernel attaches; the plugin never sees it. Needs the secret's permission.
    pub secret: Option<(SecretRef, SecretPlacement)>,
}

impl EgressRequest {
    pub fn new(method: Method, url: impl Into<String>) -> EgressRequest {
        EgressRequest {
            method,
            url: url.into(),
            headers: Vec::new(),
            body: None,
            secret: None,
        }
    }
    pub fn get(url: impl Into<String>) -> EgressRequest {
        Self::new(Method::GET, url)
    }
    pub fn post(url: impl Into<String>) -> EgressRequest {
        Self::new(Method::POST, url)
    }
    pub fn header(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }
    pub fn json<T: Serialize>(mut self, v: &T) -> Result<Self> {
        self.body = Some(serde_json::to_vec(v)?);
        Ok(self.header("content-type", "application/json"))
    }
    pub fn body(mut self, b: impl Into<Vec<u8>>) -> Self {
        self.body = Some(b.into());
        self
    }
    pub fn with_secret(mut self, r: SecretRef, at: SecretPlacement) -> Self {
        self.secret = Some((r, at));
        self
    }
}

#[derive(Debug, Clone)]
pub struct EgressResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Bytes,
}

impl EgressResponse {
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        Ok(serde_json::from_slice(&self.body)?)
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Headers a plugin may not set: they would change where or how the request goes.
pub(crate) const FORBIDDEN_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "upgrade",
    "proxy-authorization",
    "te",
    "trailer",
];

/// A plugin's egress client.
#[derive(Clone)]
pub struct EgressClient {
    ctx: Ctx,
}

impl EgressClient {
    pub(crate) fn new(ctx: Ctx) -> EgressClient {
        EgressClient { ctx }
    }

    /// Checks a URL and resolves it: https only, a manifest host, every resolved address public. Returns the
    /// URL and the addresses the request will connect to.
    pub async fn check(&self, url: &str) -> Result<(Url, Vec<SocketAddr>)> {
        self.check_scheme(url, "https").await
    }

    /// [`EgressClient::check`] for another secure scheme (`wss` for [`crate::WsClient`]).
    pub(crate) async fn check_scheme(
        &self,
        url: &str,
        scheme: &str,
    ) -> Result<(Url, Vec<SocketAddr>)> {
        let url =
            Url::parse(url).map_err(|e| KernelError::EgressRefused(format!("bad URL: {e}")))?;
        if url.scheme() != scheme {
            return Err(KernelError::EgressRefused(format!("{scheme} only")).into());
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(KernelError::EgressRefused(
                "credentials in the URL are not allowed".into(),
            )
            .into());
        }
        let host = match url.host() {
            Some(url::Host::Domain(d)) => d.trim_end_matches('.').to_ascii_lowercase(),
            Some(url::Host::Ipv4(ip)) => return Err(self.ctx.deny(format!("net:{ip}"))),
            Some(url::Host::Ipv6(ip)) => return Err(self.ctx.deny(format!("net:[{ip}]"))),
            None => return Err(KernelError::EgressRefused("no host".into()).into()),
        };
        if !self.ctx.grants().allows_host(&host) {
            return Err(self.ctx.deny(format!("net:{host}")));
        }
        let port = url.port_or_known_default().unwrap_or(443);
        let k = self.ctx.kernel()?;
        let addrs = tokio::time::timeout(k.limits.egress_timeout, k.resolver.resolve(&host, port))
            .await
            .map_err(|_| KernelError::EgressRefused(format!("{host}: DNS timed out")))?
            .map_err(|e| KernelError::EgressRefused(format!("{host}: does not resolve: {e}")))?;
        if addrs.is_empty() {
            return Err(KernelError::EgressRefused(format!("{host}: does not resolve")).into());
        }
        if let Some(bad) = addrs.iter().find(|a| !is_public_ip(a.ip())) {
            tracing::warn!(plugin = %self.ctx.id(), %host, ip = %bad.ip(), "egress to a non-public address refused");
            return Err(KernelError::EgressRefused(format!(
                "{host} resolves to a non-public address"
            ))
            .into());
        }
        Ok((url, addrs))
    }

    pub async fn get(&self, url: &str) -> Result<EgressResponse> {
        self.send(EgressRequest::get(url)).await
    }

    /// Sends a request. Redirects are not followed (a redirect could leave the manifest's hosts); proxies are
    /// not used (the checked address must be the one connected to). An attached secret is placed first, so the
    /// URL that is checked is the URL that is sent; the response and any error are scrubbed of it.
    pub async fn send(&self, req: EgressRequest) -> Result<EgressResponse> {
        let oauth_get = matches!(req.secret, Some((_, SecretPlacement::OAuth2Bearer(_))))
            && (req.method == Method::GET || req.method == Method::HEAD);
        if !oauth_get {
            return self.send_once(req).await;
        }
        // An access token may be revoked or expire early: the 401 dropped it, so the retry gets a new one.
        let resp = self.send_once(req.clone()).await?;
        if resp.status != 401 {
            return Ok(resp);
        }
        self.send_once(req).await
    }

    async fn send_once(&self, mut req: EgressRequest) -> Result<EgressResponse> {
        let k = self.ctx.kernel()?;
        let mut secret_headers: Vec<(HeaderName, HeaderValue)> = Vec::new();
        let mut used: Vec<String> = Vec::new();
        let mut secrets: Vec<crate::vault::SecretBytes> = Vec::new();
        let mut oauth_key: Option<[u8; 32]> = None;
        let mut attach = req.secret.take();
        if let Some((r, SecretPlacement::OAuth2Bearer(grant))) = &attach {
            let l = crate::oauth::load(&self.ctx, r, grant).await?;
            let (token, key) = crate::oauth::access_token(&self.ctx, grant, &l).await?;
            let value = Zeroizing::new(format!(
                "Bearer {}",
                std::str::from_utf8(token.expose())
                    .map_err(|_| KernelError::Unavailable("the access token is not text".into()))?
            ));
            secret_headers.push(sensitive("authorization", value.as_bytes())?);
            used.extend(l.used.iter().cloned());
            oauth_key = Some(key);
            secrets.push(token);
            secrets.push(l.refresh);
            secrets.extend(l.client_secret);
            attach = None;
        }
        if let Some((r, at)) = attach {
            let (secret, label) = crate::secret_use::load_for(&self.ctx, &r).await?;
            used.push(label);
            let text = || {
                std::str::from_utf8(secret.expose())
                    .map_err(|_| KernelError::Unavailable("the secret is not text".into()))
            };
            match at {
                SecretPlacement::Bearer => {
                    let value = Zeroizing::new(format!("Bearer {}", text()?));
                    secret_headers.push(sensitive("authorization", value.as_bytes())?);
                }
                SecretPlacement::Header(h) => {
                    secret_headers.push(sensitive(&h, text()?.as_bytes())?);
                }
                SecretPlacement::Url => {
                    if !req.url.is_empty() {
                        return Err(KernelError::EgressRefused(
                            "the secret is the URL; leave the request URL empty".into(),
                        )
                        .into());
                    }
                    req.url = text()?.trim().to_string();
                }
                SecretPlacement::PathSegment => {
                    req.url = place_in_path(&req.url, text()?)?;
                }
                SecretPlacement::JsonField(field) => {
                    req.body = Some(json_with_secret(req.body.as_deref(), &field, text()?)?);
                }
                SecretPlacement::WebPush { vapid, contact } => {
                    if !req.url.is_empty() {
                        return Err(KernelError::EgressRefused(
                            "the endpoint comes from the subscription; leave the request URL empty"
                                .into(),
                        )
                        .into());
                    }
                    let (key, label) = crate::secret_use::load_for(&self.ctx, &vapid).await?;
                    used.push(label);
                    let payload = req.body.take().unwrap_or_default();
                    let (url, headers, body) =
                        crate::webpush::build(&secret, &key, &contact, &payload)?;
                    req.url = url;
                    req.body = Some(body);
                    for (h, v) in headers {
                        secret_headers.push(sensitive(&h, &v)?);
                    }
                }
                SecretPlacement::OAuth2Bearer(_) => unreachable!("placed above"),
            }
            secrets.push(secret);
        }
        let (url, addrs) = self.check(&req.url).await?;
        let host = url
            .host_str()
            .unwrap_or_default()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let mut headers = reqwest::header::HeaderMap::new();
        for (name, value) in &req.headers {
            let lname = name.to_ascii_lowercase();
            if FORBIDDEN_HEADERS.contains(&lname.as_str()) {
                return Err(
                    KernelError::EgressRefused(format!("header {name} may not be set")).into(),
                );
            }
            let n = HeaderName::from_bytes(lname.as_bytes())
                .map_err(|_| KernelError::EgressRefused("bad header".into()))?;
            let v = HeaderValue::from_str(value)
                .map_err(|_| KernelError::EgressRefused("bad header value".into()))?;
            headers.append(n, v);
        }
        for (n, v) in secret_headers {
            headers.insert(n, v);
        }
        let wire = WireRequest {
            method: req.method.clone(),
            url,
            host: host.clone(),
            addrs,
            headers,
            body: req.body.map(Zeroizing::new),
            timeout: k.limits.egress_timeout,
            max_response: k.limits.egress_max_response,
        };
        self.ctx.allow(&format!("net:{host}"));
        for u in &used {
            self.ctx.allow(u);
        }
        let mut resp = match k.transport.send(wire).await {
            Ok(r) => r,
            Err(e) => {
                let msg = format!("{e:#}");
                let clean = secrets
                    .iter()
                    .fold(msg.clone(), |m, s| crate::secret_use::scrub(&m, s.expose()));
                return Err(if clean == msg {
                    e
                } else {
                    anyhow::anyhow!(clean)
                });
            }
        };
        for s in &secrets {
            resp.body = Bytes::from(crate::secret_use::scrub_bytes(&resp.body, s.expose()));
            for (_, v) in resp.headers.iter_mut() {
                *v = crate::secret_use::scrub(v, s.expose());
            }
        }
        if let (Some(key), 401) = (oauth_key, resp.status) {
            k.oauth.evict(&key);
        }
        Ok(resp)
    }

    /// A kernel-built request (an OAuth token request): checked like any other, audited (`net:<host>` and the
    /// secrets' `used` labels), the answer and errors scrubbed of `secrets`.
    pub(crate) async fn send_wire(
        &self,
        method: Method,
        url: &str,
        headers: reqwest::header::HeaderMap,
        body: Option<Zeroizing<Vec<u8>>>,
        used: &[String],
        secrets: &[&crate::vault::SecretBytes],
    ) -> Result<EgressResponse> {
        let k = self.ctx.kernel()?;
        let (url, addrs) = self.check(url).await?;
        let host = url
            .host_str()
            .unwrap_or_default()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let wire = WireRequest {
            method,
            url,
            host: host.clone(),
            addrs,
            headers,
            body,
            timeout: k.limits.egress_timeout,
            max_response: k.limits.egress_max_response,
        };
        self.ctx.allow(&format!("net:{host}"));
        for u in used {
            self.ctx.allow(u);
        }
        let mut resp = match k.transport.send(wire).await {
            Ok(r) => r,
            Err(e) => {
                let msg = format!("{e:#}");
                let clean = secrets
                    .iter()
                    .fold(msg.clone(), |m, s| crate::secret_use::scrub(&m, s.expose()));
                return Err(if clean == msg {
                    e
                } else {
                    anyhow::anyhow!(clean)
                });
            }
        };
        for s in secrets {
            resp.body = Bytes::from(crate::secret_use::scrub_bytes(&resp.body, s.expose()));
            for (_, v) in resp.headers.iter_mut() {
                *v = crate::secret_use::scrub(v, s.expose());
            }
        }
        Ok(resp)
    }

    /// Is `perm` (a `net:` permission) granted? For plugins that want to check before building a request.
    pub fn allows(&self, host: &str) -> bool {
        self.ctx.grants().has(&Permission::Net {
            host: host.to_string(),
        })
    }
}

/// The plugin's JSON object body with `field` set to the secret, serialized into one buffer sized up front (so
/// no reallocation leaves a partial copy behind). The secret's copy inside the JSON value is wiped before
/// returning, on success and on error; the returned body is wiped when the request is dropped
/// ([`WireRequest::body`]).
fn json_with_secret(body: Option<&[u8]>, field: &str, secret: &str) -> Result<Vec<u8>> {
    let mut obj: serde_json::Map<String, serde_json::Value> = match body {
        None => serde_json::Map::new(),
        Some(b) => serde_json::from_slice(b)
            .map_err(|_| KernelError::EgressRefused("the body is not a JSON object".into()))?,
    };
    // Room for the re-serialized body (numbers may grow) and the new field with every byte escaped (\u00XX).
    let cap = 2 * body.map_or(2, <[u8]>::len) + 6 * (field.len() + secret.len()) + 64;
    obj.insert(
        field.to_string(),
        serde_json::Value::String(secret.to_string()),
    );
    let mut out = Vec::with_capacity(cap);
    let written = serde_json::to_writer(&mut out, &obj);
    if let Some(serde_json::Value::String(mut s)) = obj.remove(field) {
        s.zeroize();
    }
    if written.is_err() {
        out.zeroize();
    }
    written?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_secret_is_placed_in_one_buffer() {
        let secret = "tok\"en\u{1}é";
        let out = json_with_secret(Some(br#"{"a":1E2,"t":"x"}"#), "token", secret).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["token"], secret);
        assert_eq!(v["a"], 100.0);
        // Sized up front: serializing never had to grow (and so free) a buffer holding part of the secret.
        let cap = 2 * 17 + 6 * ("token".len() + secret.len()) + 64;
        assert_eq!(out.capacity(), cap);
        assert!(json_with_secret(Some(b"[1]"), "token", "s").is_err());
        assert_eq!(json_with_secret(None, "k", "s").unwrap(), br#"{"k":"s"}"#);
    }

    #[test]
    fn ip_filter() {
        for bad in [
            "0.0.0.0",
            "0.1.2.3",
            "127.0.0.1",
            "127.9.9.9",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "224.0.0.1",
            "239.255.255.250",
            "255.255.255.255",
            "100.64.0.1",
            "100.127.255.255",
            "192.0.0.8",
            "192.0.2.1",
            "198.18.0.1",
            "198.51.100.7",
            "203.0.113.9",
            "240.0.0.1",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::127.0.0.1",
            "64:ff9b::a00:1",
            "2002:7f00:1::",
            "2002:c0a8:101::",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "2001:db8::1",
            "2001::1",
            "100::1",
        ] {
            let ip: IpAddr = bad.parse().unwrap();
            assert!(!is_public_ip(ip), "{bad} should be refused");
        }
        for good in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "172.32.0.1",
            "100.128.0.1",
            "198.20.0.1",
            "2606:4700:4700::1111",
            "2a00:1450:4001::200e",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
            "2002:808:808::",
        ] {
            let ip: IpAddr = good.parse().unwrap();
            assert!(is_public_ip(ip), "{good} should be allowed");
        }
    }
}
