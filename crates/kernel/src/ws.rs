//! WebSocket egress (`ctx.ws()`): the same rules as HTTPS egress, for exchange streams.
//!
//! - `wss://` only, to a host the manifest lists as `net:<host>`; no credentials in the URL;
//! - the host is resolved by the kernel, every address must be public, and the connection goes to one of the
//!   checked addresses and nowhere else (no proxy, no redirect);
//! - a frame may carry a secret the plugin never sees: [`WsConn::send_with_secret`] puts it in place of
//!   [`SECRET_PLACEHOLDER`] (JSON-escaped), after checking the secret's permission. That is how an OKX login
//!   frame gets the account passphrase; the signature itself comes from the vault;
//! - frames are capped at `Limits::egress_max_response` bytes;
//! - every connection is audited (`net:<host>`), and denials are audited too.
//!
//! The last hop is a [`WsTransport`]; tests swap in `testing::FakeWs`.

use std::fmt;
use std::net::SocketAddr;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use reqwest::Url;

use crate::ctx::Ctx;
use crate::egress::{EgressClient, SECRET_PLACEHOLDER};
use crate::error::{KernelError, Result};
use crate::vault::SecretRef;

/// A WebSocket message.
#[derive(Clone, PartialEq, Eq)]
pub enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close,
}

impl fmt::Debug for WsMessage {
    // A text frame may hold an attached secret: never print frames.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WsMessage::Text(t) => write!(f, "Text([{} bytes])", t.len()),
            WsMessage::Binary(b) => write!(f, "Binary([{} bytes])", b.len()),
            WsMessage::Ping(_) => f.write_str("Ping"),
            WsMessage::Pong(_) => f.write_str("Pong"),
            WsMessage::Close => f.write_str("Close"),
        }
    }
}

/// A checked WebSocket connection request.
pub struct WsTarget {
    pub url: Url,
    /// The host the URL names (lowercase, no trailing dot).
    pub host: String,
    /// The checked public addresses; the only ones a transport may connect to.
    pub addrs: Vec<SocketAddr>,
    pub timeout: Duration,
    /// Largest frame, bytes.
    pub max_frame: usize,
}

impl fmt::Debug for WsTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WsTarget {{ wss://{}/[redacted] }}", self.host)
    }
}

/// An open connection, as the transport sees it.
#[async_trait]
pub trait WsWire: Send {
    async fn send(&mut self, m: WsMessage) -> Result<()>;
    /// The next message; `None` once closed.
    async fn recv(&mut self) -> Option<Result<WsMessage>>;
}

/// Opens checked WebSocket connections.
#[async_trait]
pub trait WsTransport: Send + Sync + 'static {
    async fn connect(&self, t: WsTarget) -> Result<Box<dyn WsWire>>;
}

/// The production transport: tokio-tungstenite over rustls, connected to the checked addresses.
pub struct TungsteniteWs;

type Stream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct TungWire(Stream);

fn ws_err(e: tokio_tungstenite::tungstenite::Error) -> anyhow::Error {
    // Tungstenite errors may quote the URL; keep the kind only.
    anyhow::anyhow!("websocket: {}", ws_kind(&e))
}

fn ws_kind(e: &tokio_tungstenite::tungstenite::Error) -> &'static str {
    use tokio_tungstenite::tungstenite::Error as E;
    match e {
        E::ConnectionClosed | E::AlreadyClosed => "closed",
        E::Io(_) => "i/o error",
        E::Tls(_) => "TLS error",
        E::Capacity(_) => "frame too large",
        E::Protocol(_) => "protocol error",
        E::Http(_) | E::HttpFormat(_) => "the server refused the upgrade",
        E::Url(_) => "bad URL",
        _ => "error",
    }
}

#[async_trait]
impl WsTransport for TungsteniteWs {
    async fn connect(&self, t: WsTarget) -> Result<Box<dyn WsWire>> {
        use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
        let fut = async {
            let tcp = tokio::net::TcpStream::connect(&t.addrs[..]).await?;
            let cfg = WebSocketConfig::default()
                .max_message_size(Some(t.max_frame))
                .max_frame_size(Some(t.max_frame));
            let (ws, _) = tokio_tungstenite::client_async_tls_with_config(
                t.url.as_str(),
                tcp,
                Some(cfg),
                None,
            )
            .await
            .map_err(ws_err)?;
            anyhow::Ok(ws)
        };
        let ws = tokio::time::timeout(t.timeout, fut)
            .await
            .map_err(|_| KernelError::EgressRefused(format!("{}: connect timed out", t.host)))??;
        Ok(Box::new(TungWire(ws)))
    }
}

#[async_trait]
impl WsWire for TungWire {
    async fn send(&mut self, m: WsMessage) -> Result<()> {
        use tokio_tungstenite::tungstenite::Message as M;
        let m = match m {
            WsMessage::Text(t) => M::text(t),
            WsMessage::Binary(b) => M::binary(b),
            WsMessage::Ping(p) => M::Ping(p.into()),
            WsMessage::Pong(p) => M::Pong(p.into()),
            WsMessage::Close => M::Close(None),
        };
        self.0.send(m).await.map_err(ws_err)
    }

    async fn recv(&mut self) -> Option<Result<WsMessage>> {
        use tokio_tungstenite::tungstenite::Message as M;
        loop {
            return Some(match self.0.next().await? {
                Ok(M::Text(t)) => Ok(WsMessage::Text(t.as_str().to_string())),
                Ok(M::Binary(b)) => Ok(WsMessage::Binary(b.to_vec())),
                Ok(M::Ping(p)) => Ok(WsMessage::Ping(p.to_vec())),
                Ok(M::Pong(p)) => Ok(WsMessage::Pong(p.to_vec())),
                Ok(M::Close(_)) => Ok(WsMessage::Close),
                Ok(M::Frame(_)) => continue,
                Err(e) => Err(ws_err(e)),
            });
        }
    }
}

/// A plugin's WebSocket client (`ctx.ws()`).
#[derive(Clone)]
pub struct WsClient {
    ctx: Ctx,
}

impl WsClient {
    pub(crate) fn new(ctx: Ctx) -> WsClient {
        WsClient { ctx }
    }

    /// Connects to a `wss://` URL on a manifest host. The URL may carry a query (a Binance listen key) but no
    /// credentials.
    pub async fn connect(&self, url: &str) -> Result<WsConn> {
        let (url, addrs) = EgressClient::new(self.ctx.clone())
            .check_scheme(url, "wss")
            .await?;
        let host = url
            .host_str()
            .unwrap_or_default()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let k = self.ctx.kernel()?;
        let target = WsTarget {
            url,
            host: host.clone(),
            addrs,
            timeout: k.limits.egress_timeout,
            max_frame: k.limits.egress_max_response,
        };
        let wire = k.ws.connect(target).await?;
        self.ctx.allow(&format!("net:{host}"));
        Ok(WsConn {
            ctx: self.ctx.clone(),
            host,
            wire,
            max_frame: k.limits.egress_max_response,
        })
    }
}

/// An open WebSocket. Dropping it closes the connection.
pub struct WsConn {
    ctx: Ctx,
    host: String,
    wire: Box<dyn WsWire>,
    max_frame: usize,
}

impl fmt::Debug for WsConn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WsConn {{ {} }}", self.host)
    }
}

/// Puts `s` inside a JSON string literal.
fn json_escape(s: &str) -> String {
    let q = serde_json::Value::String(s.to_string()).to_string();
    q[1..q.len() - 1].to_string()
}

impl WsConn {
    pub fn host(&self) -> &str {
        &self.host
    }

    fn live(&self) -> Result<()> {
        if self.ctx.is_disposed() {
            return Err(KernelError::Disposed.into());
        }
        Ok(())
    }

    pub async fn send_text(&mut self, text: impl Into<String>) -> Result<()> {
        self.live()?;
        let text = text.into();
        if text.len() > self.max_frame {
            return Err(KernelError::EgressRefused("frame too large".into()).into());
        }
        self.wire.send(WsMessage::Text(text)).await
    }

    /// Sends `template` with [`SECRET_PLACEHOLDER`] (exactly once) replaced by the secret behind `r`, escaped
    /// for a JSON string. Needs the secret's permission; audited. The plugin never sees the frame as sent.
    pub async fn send_with_secret(&mut self, template: &str, r: &SecretRef) -> Result<()> {
        self.live()?;
        if template.matches(SECRET_PLACEHOLDER).count() != 1 {
            return Err(KernelError::EgressRefused(
                "the frame must hold the secret placeholder exactly once".into(),
            )
            .into());
        }
        let (secret, label) = crate::secret_use::load_for(&self.ctx, r).await?;
        let text = std::str::from_utf8(secret.expose())
            .map_err(|_| KernelError::Unavailable("the secret is not text".into()))?;
        let frame = template.replace(SECRET_PLACEHOLDER, &json_escape(text.trim()));
        self.wire.send(WsMessage::Text(frame)).await?;
        self.ctx.allow(&label);
        Ok(())
    }

    pub async fn pong(&mut self, payload: Vec<u8>) -> Result<()> {
        self.live()?;
        self.wire.send(WsMessage::Pong(payload)).await
    }

    /// Sends a ping frame (servers that close a quiet connection, such as Kraken Futures, want one a minute).
    pub async fn ping(&mut self, payload: Vec<u8>) -> Result<()> {
        self.live()?;
        self.wire.send(WsMessage::Ping(payload)).await
    }

    /// The next message; `None` once the connection closed (or the plugin stopped).
    pub async fn recv(&mut self) -> Option<Result<WsMessage>> {
        if self.ctx.is_disposed() {
            return None;
        }
        self.wire.recv().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping_and_debug() {
        assert_eq!(json_escape("a\"b\\c"), "a\\\"b\\\\c");
        assert_eq!(
            format!("{:?}", WsMessage::Text("secret".into())),
            "Text([6 bytes])"
        );
    }
}
