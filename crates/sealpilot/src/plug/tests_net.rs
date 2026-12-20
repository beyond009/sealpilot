//! Model services in tests: `m<port>.test` resolves to a public address and is sent over plain HTTP to
//! `127.0.0.1:<port>`, so the e2e tests reach a local fake through every check production makes.
//!
//! A test that sets [`ExchangeMock`] (the golden tests) gets the exchanges' real hosts (and discord.com) the same way: they resolve
//! to a public address and every request goes to the mock's URL with its path and query kept. Without it the
//! exchanges cannot be reached from tests.

use std::net::SocketAddr;

use async_trait::async_trait;
use sealpilot_kernel::{EgressResponse, EgressTransport, KernelConfig, Resolver, WireRequest};

/// Where this kernel's exchange requests go in tests (`http://127.0.0.1:<port>`), once set.
pub type ExchangeMock = std::sync::Arc<std::sync::OnceLock<String>>;

/// The exchanges' REST hosts, and Discord (the golden tests' notification channel).
const EXCHANGE_HOSTS: &[&str] = &[
    "discord.com",
    "www.okx.com",
    "api.binance.com",
    "papi.binance.com",
    "fapi.binance.com",
    "api.bybit.com",
    "api.gateio.ws",
    "api.hyperliquid.xyz",
    "api.bitget.com",
    "www.deribit.com",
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

/// The network for the next kernel started on this thread, instead of the local-server one above: the notify
/// tests use the kernel's fake transport, fake SMTP and fake DNS. (`#[tokio::test]` runs on one thread.)
pub struct NetOverride {
    pub resolver: std::sync::Arc<dyn Resolver>,
    pub transport: std::sync::Arc<dyn EgressTransport>,
    pub smtp: std::sync::Arc<dyn sealpilot_kernel::SmtpTransport>,
}

thread_local! {
    static NEXT: std::cell::RefCell<Option<NetOverride>> = const { std::cell::RefCell::new(None) };
}

pub fn override_next(o: NetOverride) {
    NEXT.with(|n| *n.borrow_mut() = Some(o));
}

pub fn install(cfg: &mut KernelConfig) -> ExchangeMock {
    let mock = ExchangeMock::default();
    if let Some(o) = NEXT.with(|n| n.borrow_mut().take()) {
        cfg.resolver = o.resolver;
        cfg.transport = o.transport;
        cfg.smtp = o.smtp;
        return mock;
    }
    cfg.resolver = std::sync::Arc::new(TestResolver { mock: mock.clone() });
    cfg.transport = std::sync::Arc::new(TestTransport { mock: mock.clone() });
    mock
}

/// The notification services' hosts, resolved to a public address by [`fake_notify_net`].
pub const NOTIFY_HOSTS: &[&str] = &[
    "api.telegram.org",
    "discord.com",
    "qyapi.weixin.qq.com",
    "sctapi.ftqq.com",
    "www.pushplus.plus",
    "api.resend.com",
    "smtp.example.com",
    "fcm.googleapis.com",
    "updates.push.services.mozilla.com",
];

/// The kernel's fake transport and fake SMTP (with fake DNS for [`NOTIFY_HOSTS`]) for the next kernel started on
/// this thread: everything up to the wire is the real kernel and plugin code.
pub fn fake_notify_net() -> (
    std::sync::Arc<sealpilot_kernel::testing::FakeTransport>,
    std::sync::Arc<sealpilot_kernel::testing::FakeSmtp>,
) {
    let resolver = sealpilot_kernel::testing::FakeResolver::default();
    for h in NOTIFY_HOSTS {
        resolver.set(h, &["93.184.216.34"]);
    }
    let transport = std::sync::Arc::new(sealpilot_kernel::testing::FakeTransport::default());
    let smtp = std::sync::Arc::new(sealpilot_kernel::testing::FakeSmtp::default());
    override_next(NetOverride {
        resolver: std::sync::Arc::new(resolver),
        transport: transport.clone(),
        smtp: smtp.clone(),
    });
    (transport, smtp)
}
