//! Model services in tests: `m<port>.test` resolves to a public address and is sent over plain HTTP to
//! `127.0.0.1:<port>`, so the e2e tests reach a local fake through every check production makes.

use std::net::SocketAddr;

use async_trait::async_trait;
use sealpilot_kernel::{EgressResponse, EgressTransport, KernelConfig, Resolver, WireRequest};

/// Where `www.okx.com` goes in tests (the golden harness's mock exchange); 0: nowhere.
pub static OKX_PORT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

fn okx_port(host: &str) -> Option<u16> {
    let p = OKX_PORT.load(std::sync::atomic::Ordering::Relaxed);
    (host == "www.okx.com" && p != 0).then_some(p)
}

pub struct TestResolver;

#[async_trait]
impl Resolver for TestResolver {
    async fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        if host.ends_with(".test") || okx_port(host).is_some() {
            return Ok(vec![SocketAddr::from(([93, 184, 216, 34], port))]);
        }
        Err(std::io::Error::other("tests resolve *.test only"))
    }
}

pub struct TestTransport;

#[async_trait]
impl EgressTransport for TestTransport {
    async fn send(&self, req: WireRequest) -> anyhow::Result<EgressResponse> {
        let port: u16 = match okx_port(&req.host) {
            Some(p) => p,
            None => req
                .host
                .strip_prefix('m')
                .and_then(|h| h.strip_suffix(".test"))
                .and_then(|p| p.parse().ok())
                .ok_or_else(|| anyhow::anyhow!("no local server for {}", req.host))?,
        };
        let mut url = req.url.clone();
        url.set_scheme("http").ok();
        url.set_host(Some("127.0.0.1"))?;
        url.set_port(Some(port)).ok();
        let mut r = reqwest::Client::new()
            .request(req.method.clone(), url)
            .headers(req.headers.clone())
            .timeout(req.timeout);
        if let Some(b) = req.body {
            r = r.body(b.to_vec());
        }
        let resp = r.send().await?;
        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_string()))
            .collect();
        let body = resp.bytes().await?;
        Ok(EgressResponse {
            status,
            headers,
            body,
        })
    }
}

pub fn install(cfg: &mut KernelConfig) {
    cfg.resolver = std::sync::Arc::new(TestResolver);
    cfg.transport = std::sync::Arc::new(TestTransport);
}
