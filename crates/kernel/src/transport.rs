//! The last hop of egress: what actually goes on the wire, after every check has passed.
//!
//! [`crate::EgressClient`] and [`crate::SmtpClient`] do the policy work (manifest hosts, public IPs after DNS,
//! secret attachment). They then hand a fully prepared request to a transport. Production uses
//! [`ReqwestTransport`] and [`LettreSmtp`]; tests swap in fakes (see `testing::FakeTransport`) so the whole
//! policy path runs without a network. A transport never decides anything: it connects to the addresses it is
//! given and nowhere else.

use std::fmt;
use std::net::SocketAddr;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use reqwest::header::HeaderMap;
use reqwest::{Method, Url};
use zeroize::Zeroizing;

use crate::egress::EgressResponse;
use crate::error::{KernelError, Result};
use crate::vault::SecretBytes;

/// A checked HTTPS request. It may carry an attached secret (in the URL, a header or the body), so its `Debug`
/// output shows the host only.
pub struct WireRequest {
    pub method: Method,
    pub url: Url,
    /// The host name the URL names (lowercase, no trailing dot).
    pub host: String,
    /// The checked public addresses of `host`; the only ones a transport may connect to.
    pub addrs: Vec<SocketAddr>,
    pub headers: HeaderMap,
    /// Wiped when the last copy is dropped: it may hold a secret placed in a JSON field.
    pub body: Option<Zeroizing<Vec<u8>>>,
    pub timeout: Duration,
    /// Largest response body, bytes.
    pub max_response: usize,
}

impl fmt::Debug for WireRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "WireRequest {{ {} https://{}/[redacted] }}",
            self.method, self.host
        )
    }
}

/// A response whose body arrives in pieces. Dropping `body` closes the request.
pub struct EgressStream {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: futures_util::stream::BoxStream<'static, Result<Bytes>>,
}

/// Sends a checked HTTPS request.
#[async_trait]
pub trait EgressTransport: Send + Sync + 'static {
    async fn send(&self, req: WireRequest) -> Result<EgressResponse>;
    /// The same, with the body handed over as it arrives (at most `max_response` bytes in all). By default
    /// the whole body comes as one piece.
    async fn send_stream(&self, req: WireRequest) -> Result<EgressStream> {
        let r = self.send(req).await?;
        Ok(EgressStream {
            status: r.status,
            headers: r.headers,
            body: Box::pin(futures_util::stream::once(async move { Ok(r.body) })),
        })
    }
}

/// The production transport: reqwest, https only, no redirects, no proxy, pinned to the checked addresses.
pub struct ReqwestTransport;

/// A reqwest error without its URL (the URL may hold a secret).
fn net_err(e: reqwest::Error) -> anyhow::Error {
    anyhow::Error::from(e.without_url())
}

impl ReqwestTransport {
    async fn open(req: WireRequest) -> Result<reqwest::Response> {
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(req.timeout)
            .resolve_to_addrs(&req.host, &req.addrs)
            .build()
            .map_err(net_err)?;
        let mut rb = client.request(req.method, req.url).headers(req.headers);
        if let Some(b) = req.body {
            // Shared without a copy; the buffer is wiped when reqwest drops the last reference.
            rb = rb.body(Bytes::from_owner(b));
        }
        rb.send().await.map_err(net_err)
    }
}

fn header_list(resp: &reqwest::Response) -> Vec<(String, String)> {
    resp.headers()
        .iter()
        .filter_map(|(n, v)| v.to_str().ok().map(|v| (n.to_string(), v.to_string())))
        .collect()
}

#[async_trait]
impl EgressTransport for ReqwestTransport {
    async fn send(&self, req: WireRequest) -> Result<EgressResponse> {
        let cap = req.max_response;
        let mut resp = Self::open(req).await?;
        let status = resp.status().as_u16();
        let headers = header_list(&resp);
        if resp.content_length().is_some_and(|n| n as usize > cap) {
            return Err(KernelError::EgressRefused(format!("response over {cap} bytes")).into());
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(net_err)? {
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

    async fn send_stream(&self, req: WireRequest) -> Result<EgressStream> {
        let cap = req.max_response;
        let resp = Self::open(req).await?;
        let status = resp.status().as_u16();
        let headers = header_list(&resp);
        // After an error the stream ends.
        let body =
            futures_util::stream::unfold((Some(resp), 0usize), move |(resp, seen)| async move {
                let mut resp = resp?;
                match resp.chunk().await {
                    Ok(Some(b)) if seen + b.len() > cap => Some((
                        Err(
                            KernelError::EgressRefused(format!("response over {cap} bytes")).into(),
                        ),
                        (None, seen),
                    )),
                    Ok(Some(b)) => {
                        let n = seen + b.len();
                        Some((Ok(b), (Some(resp), n)))
                    }
                    Ok(None) => None,
                    Err(e) => Some((Err(net_err(e)), (None, seen))),
                }
            });
        Ok(EgressStream {
            status,
            headers,
            body: Box::pin(body),
        })
    }
}

/// A checked SMTP submission. The password is attached by the kernel; `Debug` shows the host only.
pub struct SmtpWire {
    /// The server name, used for TLS certificate checks.
    pub host: String,
    /// The checked public addresses of `host`; the only ones a transport may connect to.
    pub addrs: Vec<SocketAddr>,
    pub port: u16,
    /// Port 465: TLS from the first byte. Any other port: STARTTLS, required.
    pub implicit_tls: bool,
    pub username: String,
    pub password: SecretBytes,
    /// The formatted message (RFC 5322), with its envelope.
    pub message: lettre::Message,
    pub timeout: Duration,
}

impl fmt::Debug for SmtpWire {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SmtpWire {{ {}:{} }}", self.host, self.port)
    }
}

/// Submits a checked SMTP message.
#[async_trait]
pub trait SmtpTransport: Send + Sync + 'static {
    async fn send(&self, wire: SmtpWire) -> Result<()>;
}

/// The production SMTP transport: lettre over tokio and rustls, connecting to the checked addresses only, with
/// TLS (implicit on 465, STARTTLS required elsewhere) verified against the host name.
///
/// **The password.** It stays in the kernel's [`SecretBytes`] (wiped on drop) while the connection and TLS are
/// set up. lettre's [`Credentials`](lettre::transport::smtp::authentication::Credentials) are built from it only
/// right before `AUTH`, dropped right after, and the [`SecretBytes`] is dropped (wiped) as soon as `AUTH` is
/// done, before the message is sent. What lettre 0.11 keeps that we cannot wipe (it has no `zeroize` support,
/// and its fields are private):
///
/// - the `String` inside `Credentials` (ours, sized exactly so it never reallocates), and one clone of the
///   `Credentials` per `AUTH` command (`AsyncSmtpConnection::auth` clones them; LOGIN sends two commands);
/// - the plain `\0user\0password` (PLAIN) or password (LOGIN) response each `Auth` command builds, and its
///   base64 form in the command line `AsyncSmtpConnection::command` formats into a `String`;
/// - rustls's plaintext record buffer for that line before it is encrypted.
///
/// All of these are freed, not wiped, within the one `AUTH` exchange. lettre's `tracing` feature, which logs every
/// line written including `AUTH`, must stay off (it is: see the kernel's `Cargo.toml`).
pub struct LettreSmtp;

/// The lettre credentials for one `AUTH` exchange. The password `String` is allocated at its exact length, so it
/// never reallocates and leaves no unwiped copy of a partial password behind; it is the one copy lettre owns.
pub(crate) fn smtp_credentials(
    username: &str,
    password: &SecretBytes,
) -> Result<lettre::transport::smtp::authentication::Credentials> {
    let text = std::str::from_utf8(password.expose())
        .map_err(|_| KernelError::Unavailable("the SMTP password is not text".into()))?;
    let mut secret = String::with_capacity(text.len());
    secret.push_str(text);
    Ok(lettre::transport::smtp::authentication::Credentials::new(
        username.to_string(),
        secret,
    ))
}

#[async_trait]
impl SmtpTransport for LettreSmtp {
    async fn send(&self, wire: SmtpWire) -> Result<()> {
        use lettre::transport::smtp::authentication::Mechanism;
        use lettre::transport::smtp::client::{AsyncSmtpConnection, TlsParameters};
        use lettre::transport::smtp::extension::ClientId;

        let SmtpWire {
            host,
            addrs,
            port,
            implicit_tls,
            username,
            password,
            message,
            timeout,
        } = wire;
        // Fail early on a password that is not text, before any connection (no copy is made here).
        if std::str::from_utf8(password.expose()).is_err() {
            return Err(KernelError::Unavailable("the SMTP password is not text".into()).into());
        }
        // Taken (and so wiped) right after AUTH.
        let mut password = Some(password);
        let hello = ClientId::default();
        let tls = || {
            TlsParameters::new(host.clone())
                .map_err(|e| KernelError::EgressRefused(format!("SMTP TLS: {e}")))
        };
        let mut last: Option<anyhow::Error> = None;
        for addr in &addrs {
            let addr = SocketAddr::new(addr.ip(), port);
            let implicit = if implicit_tls { Some(tls()?) } else { None };
            let conn =
                AsyncSmtpConnection::connect_tokio1(addr, Some(timeout), &hello, implicit, None)
                    .await;
            let mut conn = match conn {
                Ok(c) => c,
                Err(e) => {
                    last = Some(anyhow::anyhow!("SMTP connect: {e}"));
                    continue;
                }
            };
            let password = &mut password;
            let run = async {
                if !implicit_tls {
                    if !conn.can_starttls() {
                        anyhow::bail!("the SMTP server does not offer STARTTLS");
                    }
                    conn.starttls(tls()?, &hello).await?;
                }
                let secret = password
                    .take()
                    .ok_or_else(|| KernelError::Unavailable("the SMTP password is gone".into()))?;
                let creds = smtp_credentials(&username, &secret)?;
                let authed = conn
                    .auth(&[Mechanism::Plain, Mechanism::Login], &creds)
                    .await;
                drop(creds);
                drop(secret);
                authed?;
                conn.send(message.envelope(), &message.formatted()).await?;
                let _ = conn.quit().await;
                Ok(())
            };
            // SMTP errors carry the server's reply, never the password.
            return tokio::time::timeout(timeout, run)
                .await
                .map_err(|_| KernelError::Timeout("SMTP".into()))?;
        }
        Err(last.unwrap_or_else(|| anyhow::anyhow!("SMTP: no address to connect to")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire(password: &[u8]) -> SmtpWire {
        SmtpWire {
            host: "smtp.example.com".into(),
            // Nothing listens here: the send must fail before any AUTH.
            addrs: vec![],
            port: 587,
            implicit_tls: false,
            username: "me@example.com".into(),
            password: SecretBytes::new(password.to_vec()),
            message: lettre::Message::builder()
                .from("me@example.com".parse().unwrap())
                .to("you@example.com".parse().unwrap())
                .subject("s")
                .body(String::from("b"))
                .unwrap(),
            timeout: Duration::from_secs(1),
        }
    }

    #[test]
    fn credentials_are_built_from_the_secret_and_never_shown() {
        let pw = SecretBytes::new(b"hunter2-pw".to_vec());
        let c = smtp_credentials("me", &pw).unwrap();
        // lettre's Debug leaves both fields out; the response PLAIN sends is built from them.
        assert!(!format!("{c:?}").contains("hunter2"));
        let plain = lettre::transport::smtp::authentication::Mechanism::Plain
            .response(&c, None)
            .unwrap();
        assert_eq!(plain, "\0me\0hunter2-pw");
        let e = smtp_credentials("me", &SecretBytes::new(vec![0xff, 0xfe])).unwrap_err();
        assert!(format!("{e:#}").contains("not text"));
    }

    #[tokio::test]
    async fn a_password_that_is_not_text_is_refused_before_connecting() {
        let e = LettreSmtp.send(wire(&[0xff])).await.unwrap_err();
        assert!(format!("{e:#}").contains("not text"), "{e:#}");
        // A text password with no address gets as far as connecting, and the error names no secret.
        let e = LettreSmtp.send(wire(b"hunter2-pw")).await.unwrap_err();
        let msg = format!("{e:#} {e:?}");
        assert!(msg.contains("no address"), "{msg}");
        assert!(!msg.contains("hunter2"), "{msg}");
        assert!(!format!("{:?}", wire(b"hunter2-pw")).contains("hunter2"));
    }
}
