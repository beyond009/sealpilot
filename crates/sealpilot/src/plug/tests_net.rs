//! Model services in tests: `m<port>.test` resolves to a public address and is sent over plain HTTP to
//! `127.0.0.1:<port>`, so the e2e tests reach a local fake through every check production makes.
//!
//! A test that sets [`ExchangeMock`] (the golden tests) gets the exchanges' real hosts the same way: they resolve
//! to a public address and every request goes to the mock's URL with its path and query kept. Without it the
//! exchanges cannot be reached from tests.

use std::net::SocketAddr;

use async_trait::async_trait;
use sealpilot_kernel::{EgressResponse, EgressTransport, KernelConfig, Resolver, WireRequest};

/// Where this kernel's exchange requests go in tests (`http://127.0.0.1:<port>`), once set.
pub type ExchangeMock = std::sync::Arc<std::sync::OnceLock<String>>;

/// The exchanges' REST hosts.
const EXCHANGE_HOSTS: &[&str] = &[
    "www.okx.com",
    "api.binance.com",
    "papi.binance.com",
    "fapi.binance.com",
    "api.bybit.com",
    "api.gateio.ws",
    "api.hyperliquid.xyz",
];

fn mocked(mock: &ExchangeMock, host: &str) -> Option<String> {
    mock.get()
        .filter(|_| EXCHANGE_HOSTS.contains(&host))
        .cloned()
}

pub struct TestResolver {
    pub mock: ExchangeMock,
}

#[async_trait]
impl Resolver for TestResolver {
    async fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        if host.ends_with(".test") || mocked(&self.mock, host).is_some() {
            return Ok(vec![SocketAddr::from(([93, 184, 216, 34], port))]);
        }
        Err(std::io::Error::other("tests resolve *.test only"))
    }
}

pub struct TestTransport {
    pub mock: ExchangeMock,
}

#[async_trait]
impl EgressTransport for TestTransport {
    async fn send(&self, req: WireRequest) -> anyhow::Result<EgressResponse> {
        let mut url = req.url.clone();
        if let Some(m) = mocked(&self.mock, &req.host) {
            let base = reqwest::Url::parse(&m)?;
            url.set_scheme(base.scheme()).ok();
            url.set_host(base.host_str())?;
            url.set_port(base.port()).ok();
        } else {
            let port: u16 = req
                .host
                .strip_prefix('m')
                .and_then(|h| h.strip_suffix(".test"))
                .and_then(|p| p.parse().ok())
                .ok_or_else(|| anyhow::anyhow!("no local server for {}", req.host))?;
            url.set_scheme("http").ok();
            url.set_host(Some("127.0.0.1"))?;
            url.set_port(Some(port)).ok();
        }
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

pub fn install(cfg: &mut KernelConfig) -> ExchangeMock {
    let mock = ExchangeMock::default();
    cfg.resolver = std::sync::Arc::new(TestResolver { mock: mock.clone() });
    cfg.transport = std::sync::Arc::new(TestTransport { mock: mock.clone() });
    mock
}
