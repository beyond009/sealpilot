//! How the clients reach an exchange: a [`Transport`] for HTTPS and WebSocket, and [`Keys`] for signing.
//!
//! The clients build each request (URL, headers, the string to sign) and never hold an API secret: they ask
//! [`Keys`] for an HMAC of a message, and they mark where the OKX passphrase goes, which the transport fills
//! in. Inside SealPilot both are backed by the plugin kernel (egress checks, vault signing, the secret attached
//! by the kernel). [`DirectTransport`] and [`LocalKeys`] are the plain network and an in-memory key, for tests
//! and tools.

use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Sha256, Sha512};
use tokio_tungstenite::tungstenite::Message as Ws;

use crate::{Credentials, ExchangeError, USER_AGENT};

/// Where a WebSocket login frame wants the account passphrase; the transport replaces it (JSON-escaped).
pub const PASSPHRASE: &str = "{passphrase}";

/// A stored field of an account's key: what the add form calls API key, secret and passphrase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyField {
    Key,
    Secret,
    Passphrase,
}

impl KeyField {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Secret => "secret",
            Self::Passphrase => "passphrase",
        }
    }
}

/// An OAuth 2.0 refresh-token grant made of the account's stored fields: the transport trades the refresh token
/// for access tokens at `token_url` and sends them as `Authorization: Bearer`. Inside SealPilot the kernel does
/// it (`SecretPlacement::OAuth2Bearer`), so neither the client nor the plugin holds a token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuth2 {
    pub token_url: String,
    /// The field holding the refresh token.
    pub refresh: KeyField,
    /// The field holding the client secret, if the endpoint wants one.
    pub client_secret: Option<KeyField>,
    /// Scopes to ask for (space-separated); `None`: the grant's own.
    pub scope: Option<String>,
    /// The token request's body is JSON (otherwise a form).
    pub json: bool,
}

/// A secret the transport attaches to a request; the client never holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attach {
    /// The account's field as this header's value: brokers that take their API secret as a header.
    Header {
        name: &'static str,
        field: KeyField,
    },
    OAuth2(OAuth2),
}

/// What the token endpoint said when asked for a token with one scope ([`Transport::oauth2_probe`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeProbe {
    /// A token was issued; the scopes it carries, when the server says.
    Granted(Option<Vec<String>>),
    /// Refused with this OAuth error code.
    Refused(String),
    /// Neither (another status or a non-OAuth answer).
    Unclear(u16),
}

/// One HTTPS request as the client built it.
#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// Attach the account passphrase as this header (OKX).
    pub passphrase_header: Option<&'static str>,
    /// Another secret the transport attaches (a header, an OAuth access token).
    pub attach: Option<Attach>,
    /// Longer than the default (history file downloads).
    pub timeout: Option<Duration>,
}

impl HttpRequest {
    pub fn new(method: &'static str, url: impl Into<String>) -> HttpRequest {
        HttpRequest {
            method,
            url: url.into(),
            headers: Vec::new(),
            body: None,
            passphrase_header: None,
            attach: None,
            timeout: None,
        }
    }
    pub fn get(url: impl Into<String>) -> HttpRequest {
        Self::new("GET", url)
    }
    pub fn header(mut self, k: &str, v: impl Into<String>) -> Self {
        self.headers.push((k.to_string(), v.into()));
        self
    }
    pub fn json(mut self, v: &serde_json::Value) -> Self {
        self.body = Some(v.to_string().into_bytes());
        self.header("content-type", "application/json")
    }
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// A received WebSocket frame.
#[derive(Debug, Clone, PartialEq)]
pub enum WsFrame {
    Text(String),
    Ping(Vec<u8>),
    Close,
    Other,
}

/// An open WebSocket.
#[async_trait]
pub trait WsLink: Send {
    async fn send(&mut self, text: String) -> Result<(), ExchangeError>;
    /// Sends `template` with [`PASSPHRASE`] replaced by the account passphrase.
    async fn send_login(&mut self, template: String, keys: &dyn Keys) -> Result<(), ExchangeError>;
    async fn pong(&mut self, payload: Vec<u8>) -> Result<(), ExchangeError>;
    /// Sends a ping frame (keep-alive for servers that want the client to ping).
    async fn ping(&mut self, payload: Vec<u8>) -> Result<(), ExchangeError>;
    /// The next frame; `None` when the connection closed.
    async fn recv(&mut self) -> Option<Result<WsFrame, ExchangeError>>;
}

/// The network.
#[async_trait]
pub trait Transport: Send + Sync {
    /// Sends a request. `keys` is the account the request is for, when the passphrase must be attached.
    async fn send(
        &self,
        req: HttpRequest,
        keys: Option<&dyn Keys>,
    ) -> Result<HttpResponse, ExchangeError>;
    /// Opens a WebSocket (wss).
    async fn ws(&self, url: &str) -> Result<Box<dyn WsLink>, ExchangeError>;
    /// The scopes a fresh access token of the account's OAuth grant carries; `None` when the server does not say.
    async fn oauth2_scopes(
        &self,
        grant: &OAuth2,
        keys: &dyn Keys,
    ) -> Result<Option<Vec<String>>, ExchangeError> {
        let _ = (grant, keys);
        Err(ExchangeError::Missing("OAuth scopes"))
    }
    /// Asks for an access token with exactly `scope` and reports whether the server gave one (the token is
    /// dropped).
    async fn oauth2_probe(
        &self,
        grant: &OAuth2,
        keys: &dyn Keys,
        scope: &str,
    ) -> Result<ScopeProbe, ExchangeError> {
        let _ = (grant, keys, scope);
        Err(ExchangeError::Missing("OAuth scope probe"))
    }
}

/// An account's API key and signing. The secret stays behind this trait.
#[async_trait]
pub trait Keys: Send + Sync {
    /// The SealPilot account id (0 for a key that is not stored yet).
    fn account(&self) -> i64;
    /// The API key (public part) or, for Hyperliquid, the address.
    fn key(&self) -> &str;
    async fn hmac_sha256(&self, msg: &[u8]) -> Result<[u8; 32], ExchangeError>;
    async fn hmac_sha512(&self, msg: &[u8]) -> Result<Vec<u8>, ExchangeError>;
    /// HMAC-SHA512 keyed by the base64-decoded secret (Kraken).
    async fn hmac_sha512_b64key(&self, msg: &[u8]) -> Result<Vec<u8>, ExchangeError> {
        let _ = msg;
        Err(ExchangeError::Missing("base64-keyed HMAC signing"))
    }
    /// ES256 (ECDSA P-256, SHA-256) with the PEM private key: the 64-byte `r‖s` of a JWT (Coinbase CDP keys).
    async fn es256(&self, msg: &[u8]) -> Result<[u8; 64], ExchangeError> {
        let _ = msg;
        Err(ExchangeError::Missing("ES256 signing"))
    }
    /// The passphrase, for transports that attach it themselves ([`DirectTransport`]).
    fn local_passphrase(&self) -> Option<String> {
        None
    }
    /// A stored field, for transports that attach it themselves ([`DirectTransport`]).
    fn local_field(&self, field: KeyField) -> Option<String> {
        match field {
            KeyField::Passphrase => self.local_passphrase(),
            _ => None,
        }
    }
}

/// Keys held in memory.
pub struct LocalKeys {
    pub account: i64,
    pub creds: Credentials,
}

#[async_trait]
impl Keys for LocalKeys {
    fn account(&self) -> i64 {
        self.account
    }
    fn key(&self) -> &str {
        &self.creds.key
    }
    async fn hmac_sha256(&self, msg: &[u8]) -> Result<[u8; 32], ExchangeError> {
        let mut m = Hmac::<Sha256>::new_from_slice(self.creds.secret.as_bytes())
            .map_err(|_| ExchangeError::Missing("secret"))?;
        m.update(msg);
        Ok(m.finalize().into_bytes().into())
    }
    async fn hmac_sha512(&self, msg: &[u8]) -> Result<Vec<u8>, ExchangeError> {
        let mut m = Hmac::<Sha512>::new_from_slice(self.creds.secret.as_bytes())
            .map_err(|_| ExchangeError::Missing("secret"))?;
        m.update(msg);
        Ok(m.finalize().into_bytes().to_vec())
    }
    async fn hmac_sha512_b64key(&self, msg: &[u8]) -> Result<Vec<u8>, ExchangeError> {
        use base64::Engine;
        let text: String = self
            .creds
            .secret
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let key = base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(|_| ExchangeError::Missing("secret"))?;
        let mut m =
            Hmac::<Sha512>::new_from_slice(&key).map_err(|_| ExchangeError::Missing("secret"))?;
        m.update(msg);
        Ok(m.finalize().into_bytes().to_vec())
    }
    fn local_passphrase(&self) -> Option<String> {
        self.creds.passphrase.clone()
    }
    fn local_field(&self, field: KeyField) -> Option<String> {
        match field {
            KeyField::Key => Some(self.creds.key.clone()),
            KeyField::Secret => Some(self.creds.secret.clone()),
            KeyField::Passphrase => self.creds.passphrase.clone(),
        }
    }
}

fn net(e: reqwest::Error) -> ExchangeError {
    ExchangeError::Network(e.without_url().to_string())
}

/// The plain network: reqwest and tokio-tungstenite.
pub struct DirectTransport {
    http: reqwest::Client,
}

impl Default for DirectTransport {
    fn default() -> Self {
        DirectTransport {
            http: reqwest::Client::builder()
                .user_agent(USER_AGENT)
                .timeout(Duration::from_secs(20))
                .build()
                .expect("http client"),
        }
    }
}

#[async_trait]
impl Transport for DirectTransport {
    async fn send(
        &self,
        req: HttpRequest,
        keys: Option<&dyn Keys>,
    ) -> Result<HttpResponse, ExchangeError> {
        let method = reqwest::Method::from_bytes(req.method.as_bytes())
            .map_err(|_| ExchangeError::Network("bad method".into()))?;
        let mut rb = self.http.request(method, &req.url);
        for (k, v) in &req.headers {
            rb = rb.header(k, v);
        }
        if let Some(h) = req.passphrase_header {
            let p = keys.and_then(|k| k.local_passphrase()).unwrap_or_default();
            rb = rb.header(h, p);
        }
        match (&req.attach, keys) {
            (None, _) => {}
            (Some(_), None) => return Err(ExchangeError::Missing("keys")),
            (Some(Attach::Header { name, field }), Some(k)) => {
                rb = rb.header(*name, k.local_field(*field).unwrap_or_default());
            }
            (Some(Attach::OAuth2(g)), Some(k)) => {
                let (_, token, ..) = self.token(g, k, g.scope.as_deref()).await?;
                let token = token.ok_or_else(|| {
                    ExchangeError::Refused("the token endpoint gave no access token".into())
                })?;
                rb = rb.bearer_auth(token);
            }
        }
        if let Some(t) = req.timeout {
            rb = rb.timeout(t);
        }
        if let Some(b) = req.body {
            rb = rb.body(b);
        }
        let r = rb.send().await.map_err(net)?;
        let status = r.status().as_u16();
        let body = r.bytes().await.map_err(net)?.to_vec();
        Ok(HttpResponse { status, body })
    }

    async fn ws(&self, url: &str) -> Result<Box<dyn WsLink>, ExchangeError> {
        let (ws, _) = tokio::time::timeout(
            Duration::from_secs(15),
            tokio_tungstenite::connect_async(url),
        )
        .await
        .map_err(|e| ExchangeError::Network(e.to_string()))?
        .map_err(|e| ExchangeError::Network(e.to_string()))?;
        Ok(Box::new(DirectWs(ws)))
    }

    async fn oauth2_scopes(
        &self,
        grant: &OAuth2,
        keys: &dyn Keys,
    ) -> Result<Option<Vec<String>>, ExchangeError> {
        let (status, token, scope, _) = self.token(grant, keys, grant.scope.as_deref()).await?;
        if token.is_none() {
            return Err(ExchangeError::Refused(format!(
                "the token endpoint gave no access token: HTTP {status}"
            )));
        }
        Ok(scope.map(|s| s.split_whitespace().map(str::to_string).collect()))
    }

    async fn oauth2_probe(
        &self,
        grant: &OAuth2,
        keys: &dyn Keys,
        scope: &str,
    ) -> Result<ScopeProbe, ExchangeError> {
        let (status, token, scopes, error) = self.token(grant, keys, Some(scope)).await?;
        Ok(match (token, error) {
            (Some(_), _) => ScopeProbe::Granted(
                scopes.map(|s| s.split_whitespace().map(str::to_string).collect()),
            ),
            (None, Some(e)) if (400..500).contains(&status) => ScopeProbe::Refused(e),
            _ => ScopeProbe::Unclear(status),
        })
    }
}

impl DirectTransport {
    /// A token request (tools and tests; SealPilot's kernel does its own): status, access token, the answer's
    /// `scope` and OAuth `error`.
    async fn token(
        &self,
        g: &OAuth2,
        k: &dyn Keys,
        scope: Option<&str>,
    ) -> Result<(u16, Option<String>, Option<String>, Option<String>), ExchangeError> {
        let mut fields = vec![
            ("grant_type".to_string(), "refresh_token".to_string()),
            (
                "refresh_token".to_string(),
                k.local_field(g.refresh).unwrap_or_default(),
            ),
        ];
        if let Some(f) = g.client_secret {
            fields.push(("client_secret".into(), k.local_field(f).unwrap_or_default()));
        }
        if let Some(s) = scope {
            fields.push(("scope".into(), s.to_string()));
        }
        let rb = self.http.post(&g.token_url);
        let rb = if g.json {
            let obj: serde_json::Map<String, serde_json::Value> = fields
                .into_iter()
                .map(|(a, b)| (a, serde_json::Value::String(b)))
                .collect();
            rb.json(&obj)
        } else {
            rb.form(&fields)
        };
        let r = rb.send().await.map_err(net)?;
        let status = r.status().as_u16();
        let v: serde_json::Value = r.json().await.unwrap_or(serde_json::Value::Null);
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
        let ok = (200..300).contains(&status);
        let error = s("error").or_else(|| {
            v.pointer("/error/code")
                .and_then(|x| x.as_str())
                .map(str::to_string)
        });
        Ok((status, s("access_token").filter(|_| ok), s("scope"), error))
    }
}

type Stream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct DirectWs(Stream);

fn ws_err(e: impl std::fmt::Display) -> ExchangeError {
    ExchangeError::Network(e.to_string())
}

/// Puts a value in a JSON string literal.
pub fn json_escape(s: &str) -> String {
    let q = serde_json::Value::String(s.to_string()).to_string();
    q[1..q.len() - 1].to_string()
}

#[async_trait]
impl WsLink for DirectWs {
    async fn send(&mut self, text: String) -> Result<(), ExchangeError> {
        self.0.send(Ws::text(text)).await.map_err(ws_err)
    }
    async fn send_login(&mut self, template: String, keys: &dyn Keys) -> Result<(), ExchangeError> {
        let p = keys.local_passphrase().unwrap_or_default();
        self.send(template.replace(PASSPHRASE, &json_escape(&p)))
            .await
    }
    async fn pong(&mut self, payload: Vec<u8>) -> Result<(), ExchangeError> {
        self.0.send(Ws::Pong(payload.into())).await.map_err(ws_err)
    }
    async fn ping(&mut self, payload: Vec<u8>) -> Result<(), ExchangeError> {
        self.0.send(Ws::Ping(payload.into())).await.map_err(ws_err)
    }
    async fn recv(&mut self) -> Option<Result<WsFrame, ExchangeError>> {
        let m = self.0.next().await?;
        Some(match m {
            Ok(Ws::Text(t)) => Ok(WsFrame::Text(t.as_str().to_string())),
            Ok(Ws::Ping(p)) => Ok(WsFrame::Ping(p.to_vec())),
            Ok(Ws::Close(_)) => Ok(WsFrame::Close),
            Ok(_) => Ok(WsFrame::Other),
            Err(e) => Err(ws_err(e)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_keys_sign() {
        let k = LocalKeys {
            account: 1,
            creds: Credentials {
                key: "k".into(),
                secret: "secret".into(),
                passphrase: Some("p\"q".into()),
                ..Default::default()
            },
        };
        assert_eq!(
            hex::encode(k.hmac_sha256(b"a=1").await.unwrap()),
            "82b8b502fa852da323a3e5b1bfb10a043ece1551b5c16576d9a995590596389a"
        );
        assert_eq!(k.hmac_sha512(b"x").await.unwrap().len(), 64);
        assert_eq!(json_escape("p\"q"), "p\\\"q");
    }
}
