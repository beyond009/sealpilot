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
use crate::vault::SecretRef;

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
const FORBIDDEN_HEADERS: &[&str] = &[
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
        let url =
            Url::parse(url).map_err(|e| KernelError::EgressRefused(format!("bad URL: {e}")))?;
        if url.scheme() != "https" {
            return Err(KernelError::EgressRefused("https only".into()).into());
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
    /// not used (the checked address must be the one connected to).
    pub async fn send(&self, req: EgressRequest) -> Result<EgressResponse> {
        let (url, addrs) = self.check(&req.url).await?;
        let host = url
            .host_str()
            .unwrap_or_default()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let k = self.ctx.kernel()?;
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
        if let Some((r, at)) = &req.secret {
            let Some(perm) = r.permission() else {
                return Err(self.ctx.deny(format!("secrets:{}", r.scope())));
            };
            self.ctx.require(&perm)?;
            let secret = k.secrets.load(r).await?;
            let text = std::str::from_utf8(secret.expose())
                .map_err(|_| KernelError::Unavailable("the secret is not text".into()))?;
            let (name, value) = match at {
                SecretPlacement::Bearer => {
                    (reqwest::header::AUTHORIZATION, format!("Bearer {text}"))
                }
                SecretPlacement::Header(h) => (
                    HeaderName::from_bytes(h.to_ascii_lowercase().as_bytes())
                        .map_err(|_| KernelError::EgressRefused("bad header".into()))?,
                    text.to_string(),
                ),
            };
            let mut v = HeaderValue::from_str(&value)
                .map_err(|_| KernelError::Unavailable("bad secret".into()))?;
            v.set_sensitive(true);
            headers.insert(name, v);
            self.ctx.allow(&perm.to_string());
        }
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(k.limits.egress_timeout)
            .resolve_to_addrs(&host, &addrs)
            .build()?;
        let mut rb = client.request(req.method.clone(), url).headers(headers);
        if let Some(b) = req.body {
            rb = rb.body(b);
        }
        self.ctx.allow(&format!("net:{host}"));
        let mut resp = rb.send().await?;
        let status = resp.status().as_u16();
        let headers: Vec<(String, String)> = resp
            .headers()
            .iter()
            .filter_map(|(n, v)| v.to_str().ok().map(|v| (n.to_string(), v.to_string())))
            .collect();
        let cap = k.limits.egress_max_response;
        if resp.content_length().is_some_and(|n| n as usize > cap) {
            return Err(KernelError::EgressRefused(format!("response over {cap} bytes")).into());
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            if body.len() + chunk.len() > cap {
                return Err(
                    KernelError::EgressRefused(format!("response over {cap} bytes")).into(),
                );
            }
            body.extend_from_slice(&chunk);
        }
        Ok(EgressResponse {
            status,
            headers,
            body: Bytes::from(body),
        })
    }

    /// Is `perm` (a `net:` permission) granted? For plugins that want to check before building a request.
    pub fn allows(&self, host: &str) -> bool {
        self.ctx.grants().has(&Permission::Net {
            host: host.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
