//! Notification channels. Each one gets the alert text only, never keys or trades.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum NotifyError {
    #[error("network: {0}")]
    Network(String),
    #[error("the channel refused the message: {0}")]
    Refused(String),
}

/// Channel settings as stored (secrets are encrypted by the caller before storing).
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChannelConfig {
    Telegram {
        bot_token: String,
        chat_id: String,
    },
    Discord {
        webhook_url: String,
    },
    /// WeCom (企业微信) group robot.
    Wecom {
        webhook_url: String,
    },
    /// ServerChan (Server酱), delivers to WeChat.
    Serverchan {
        send_key: String,
    },
    /// PushPlus, delivers to WeChat.
    Pushplus {
        token: String,
    },
    /// Email through Resend's API (resend.com). `from` must be on a domain verified in Resend.
    Resend {
        api_key: String,
        from: String,
        to: String,
    },
    /// Email over SMTP. Port 465 uses TLS from the start, any other port STARTTLS.
    Email {
        smtp_host: String,
        smtp_port: String,
        username: String,
        password: String,
        from: String,
        to: String,
    },
}

impl std::fmt::Debug for ChannelConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ChannelConfig::{} {{ .. }}", self.kind())
    }
}

impl ChannelConfig {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Telegram { .. } => "telegram",
            Self::Discord { .. } => "discord",
            Self::Wecom { .. } => "wecom",
            Self::Serverchan { .. } => "serverchan",
            Self::Pushplus { .. } => "pushplus",
            Self::Email { .. } => "email",
            Self::Resend { .. } => "resend",
        }
    }
}

#[async_trait]
pub trait Channel: Send + Sync {
    async fn send(&self, title: &str, text: &str) -> Result<(), NotifyError>;
}

pub struct HttpChannel {
    http: reqwest::Client,
    cfg: ChannelConfig,
}

impl HttpChannel {
    pub fn new(cfg: ChannelConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .expect("http client");
        Self { http, cfg }
    }
}

/// One HTTP request as a channel sends it. It holds the channel's secret, so `Debug` shows the host only.
#[derive(Clone, PartialEq, Eq)]
pub struct WireRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl std::fmt::Debug for WireRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let host = self
            .url
            .split("://")
            .nth(1)
            .and_then(|r| r.split('/').next())
            .unwrap_or("");
        write!(f, "WireRequest {{ {} https://{host}/.. }}", self.method)
    }
}

/// Message formatting per channel kind: the bodies, URLs and limits every sender uses (the app's
/// [`HttpChannel`] and the `notify.*` plugins), so the two can never drift apart.
pub mod format {
    use serde_json::{json, Value};

    use super::truncate;

    /// The fallback subject or title.
    pub const APP: &str = "SealPilot";

    /// Title and text in one message, as chat channels show it.
    pub fn joined(title: &str, text: &str) -> String {
        if title.is_empty() {
            text.to_string()
        } else {
            format!("{title}\n{text}")
        }
    }

    pub const TELEGRAM_SEND: &str = "https://api.telegram.org/bot{secret}/sendMessage";

    pub fn telegram_body(chat_id: &str, title: &str, text: &str) -> Value {
        json!({"chat_id": chat_id, "text": truncate(&joined(title, text), 4000), "disable_web_page_preview": true})
    }

    pub fn discord_body(title: &str, text: &str) -> Value {
        json!({"content": truncate(&joined(title, text), 1900)})
    }

    pub fn wecom_body(title: &str, text: &str) -> Value {
        json!({"msgtype": "text", "text": {"content": truncate(&joined(title, text), 2000)}})
    }

    pub const SERVERCHAN_SEND: &str = "https://sctapi.ftqq.com/{secret}.send";

    /// The form ServerChan takes, URL-encoded.
    pub fn serverchan_form(title: &str, text: &str) -> Vec<u8> {
        let fields = [
            (
                "title",
                truncate(if title.is_empty() { text } else { title }, 32),
            ),
            ("desp", truncate(text, 4000)),
        ];
        serde_urlencoded::to_string(fields)
            .unwrap_or_default()
            .into_bytes()
    }

    pub const PUSHPLUS_SEND: &str = "https://www.pushplus.plus/send";

    /// PushPlus's body without the token (the sender adds `token`).
    pub fn pushplus_body(title: &str, text: &str) -> Value {
        json!({"title": truncate(if title.is_empty() { APP } else { title }, 100), "content": truncate(text, 4000), "template": "txt"})
    }

    pub const RESEND_SEND: &str = "https://api.resend.com/emails";

    pub fn resend_body(from: &str, to: &str, title: &str, text: &str) -> Value {
        json!({
            "from": from.trim(),
            "to": to.split([',', ';']).map(str::trim).filter(|x| !x.is_empty()).collect::<Vec<_>>(),
            "subject": email_subject(title),
            "text": text,
        })
    }

    pub fn email_subject(title: &str) -> String {
        truncate(if title.is_empty() { APP } else { title }, 120)
    }

    /// The Web Push payload the service worker shows. `url`: the app page a tap opens (the route of the first link
    /// to the app in the text: a trade to write notes on, a position to plan); without one the worker opens the
    /// alert log.
    pub fn push_payload(title: &str, text: &str) -> String {
        let mut v = json!({"title": title, "body": truncate(text, 3000)});
        if let Some(route) = push_route(text) {
            v["url"] = json!(format!("/{route}"));
        }
        v.to_string()
    }

    /// The app route (`#trades/t/...`) of the first http(s) link in the text that has one.
    pub fn push_route(text: &str) -> Option<&str> {
        text.split_whitespace()
            .filter(|w| w.starts_with("https://") || w.starts_with("http://"))
            .find_map(|w| {
                let route = &w[w.find("/#")? + 1..];
                let ok = route.len() > 1
                    && route[1..]
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "/-_.:%".contains(c));
                ok.then_some(route)
            })
    }
}

fn json_request(url: String, body: &serde_json::Value) -> WireRequest {
    WireRequest {
        method: "POST",
        url,
        headers: vec![("content-type".into(), "application/json".into())],
        body: serde_json::to_vec(body).unwrap_or_default(),
    }
}

/// The HTTP request a channel sends for one message; `None` for SMTP email.
pub fn http_request(cfg: &ChannelConfig, title: &str, text: &str) -> Option<WireRequest> {
    use format::*;
    let with_secret = |tpl: &str, s: &str| tpl.replace("{secret}", s);
    Some(match cfg {
        ChannelConfig::Telegram { bot_token, chat_id } => json_request(
            with_secret(TELEGRAM_SEND, bot_token),
            &telegram_body(chat_id, title, text),
        ),
        ChannelConfig::Discord { webhook_url } => {
            json_request(webhook_url.clone(), &discord_body(title, text))
        }
        ChannelConfig::Wecom { webhook_url } => {
            json_request(webhook_url.clone(), &wecom_body(title, text))
        }
        ChannelConfig::Serverchan { send_key } => WireRequest {
            method: "POST",
            url: with_secret(SERVERCHAN_SEND, send_key),
            headers: vec![(
                "content-type".into(),
                "application/x-www-form-urlencoded".into(),
            )],
            body: serverchan_form(title, text),
        },
        ChannelConfig::Pushplus { token } => {
            let mut body = pushplus_body(title, text);
            body["token"] = serde_json::Value::from(token.as_str());
            json_request(PUSHPLUS_SEND.into(), &body)
        }
        ChannelConfig::Resend { api_key, from, to } => {
            let mut r = json_request(RESEND_SEND.into(), &resend_body(from, to, title, text));
            r.headers
                .push(("authorization".into(), format!("Bearer {api_key}")));
            r
        }
        ChannelConfig::Email { .. } => return None,
    })
}

/// Reads a channel's answer: an HTTP error with the service's own explanation, or the error code that WeCom,
/// ServerChan and PushPlus put in a 200 body.
pub fn check_response(kind: &str, status: u16, text: &str) -> Result<(), NotifyError> {
    if !(200..300).contains(&status) {
        // Show the service's own explanation when it gives one (Resend, Discord, Telegram all do).
        let v: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
        let why = ["message", "description", "msg"]
            .iter()
            .find_map(|k| v.get(*k).and_then(|x| x.as_str()))
            .map(str::to_string)
            .unwrap_or_else(|| truncate(text, 200));
        return Err(NotifyError::Refused(format!("HTTP {status} {why}")));
    }
    let v: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    let code = v
        .get("errcode")
        .or_else(|| v.get("code"))
        .and_then(|c| c.as_i64());
    match (kind, code) {
        ("wecom" | "serverchan", Some(c)) if c != 0 => {
            Err(NotifyError::Refused(truncate(text, 200)))
        }
        ("pushplus", Some(c)) if c != 200 => Err(NotifyError::Refused(truncate(text, 200))),
        _ => Ok(()),
    }
}

#[async_trait]
impl Channel for HttpChannel {
    async fn send(&self, title: &str, text: &str) -> Result<(), NotifyError> {
        if let ChannelConfig::Email {
            smtp_host,
            smtp_port,
            username,
            password,
            from,
            to,
        } = &self.cfg
        {
            return send_email(
                smtp_host, smtp_port, username, password, from, to, title, text,
            )
            .await;
        }
        let Some(w) = http_request(&self.cfg, title, text) else {
            return Err(NotifyError::Refused("not an HTTP channel".into()));
        };
        let mut req = self.http.post(&w.url).body(w.body);
        for (k, v) in &w.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        // Errors are reported without the URL: it may contain the token.
        let r = req
            .send()
            .await
            .map_err(|e| NotifyError::Network(e.without_url().to_string()))?;
        let status = r.status().as_u16();
        let text = r.text().await.unwrap_or_default();
        check_response(self.cfg.kind(), status, &text)
    }
}

/// The email as it is sent over SMTP.
pub fn email_message(
    from: &str,
    to: &str,
    title: &str,
    text: &str,
) -> Result<lettre::Message, NotifyError> {
    use lettre::message::header::ContentType;
    let bad = |what: &str| NotifyError::Refused(format!("invalid {what} address"));
    lettre::Message::builder()
        .from(from.trim().parse().map_err(|_| bad("from"))?)
        .to(to.trim().parse().map_err(|_| bad("to"))?)
        .subject(format::email_subject(title))
        .header(ContentType::TEXT_PLAIN)
        .body(text.to_string())
        .map_err(|e| NotifyError::Refused(e.to_string()))
}

#[allow(clippy::too_many_arguments)]
async fn send_email(
    host: &str,
    port: &str,
    user: &str,
    pass: &str,
    from: &str,
    to: &str,
    title: &str,
    text: &str,
) -> Result<(), NotifyError> {
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
    let port: u16 = port
        .trim()
        .parse()
        .map_err(|_| NotifyError::Refused("the SMTP port must be a number".into()))?;
    let msg = email_message(from, to, title, text)?;
    let builder = if port == 465 {
        AsyncSmtpTransport::<Tokio1Executor>::relay(host.trim())
    } else {
        AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host.trim())
    }
    .map_err(|e| NotifyError::Network(e.to_string()))?;
    let mailer = builder
        .port(port)
        .credentials(Credentials::new(user.trim().to_string(), pass.to_string()))
        .timeout(Some(std::time::Duration::from_secs(20)))
        .build();
    // SMTP errors carry the server's reply, never the password.
    mailer
        .send(msg)
        .await
        .map(|_| ())
        .map_err(|e| NotifyError::Refused(e.to_string()))
}

/// A chat that recently wrote to a Telegram bot.
#[derive(Debug, Clone, Serialize)]
pub struct TelegramChat {
    pub id: String,
    pub name: String,
    /// private, group, supergroup or channel
    pub kind: String,
}

/// The bot's username and the chats that wrote to it recently (Telegram keeps updates for 24 hours).
pub async fn telegram_lookup(
    http: &reqwest::Client,
    bot_token: &str,
) -> Result<(String, Vec<TelegramChat>), NotifyError> {
    let token = bot_token.trim();
    if token.is_empty() || token.contains('/') {
        return Err(NotifyError::Refused(
            "that does not look like a bot token".into(),
        ));
    }
    let get = |method: &str| {
        http.get(format!("https://api.telegram.org/bot{token}/{method}"))
            .send()
    };
    let me: serde_json::Value = get("getMe")
        .await
        .map_err(|e| NotifyError::Network(e.without_url().to_string()))?
        .json()
        .await
        .map_err(|e| NotifyError::Network(e.without_url().to_string()))?;
    if me.get("ok").and_then(|x| x.as_bool()) != Some(true) {
        return Err(NotifyError::Refused(
            me.get("description")
                .and_then(|x| x.as_str())
                .unwrap_or("Telegram rejected the token")
                .to_string(),
        ));
    }
    let username = me
        .pointer("/result/username")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let up: serde_json::Value = get("getUpdates?limit=100&allowed_updates=%5B%22message%22%2C%22channel_post%22%2C%22my_chat_member%22%5D")
        .await
        .map_err(|e| NotifyError::Network(e.without_url().to_string()))?
        .json()
        .await
        .map_err(|e| NotifyError::Network(e.without_url().to_string()))?;
    Ok((username, telegram_chats(&up)))
}

/// Distinct chats in a getUpdates reply, newest first.
pub fn telegram_chats(updates: &serde_json::Value) -> Vec<TelegramChat> {
    let mut out: Vec<TelegramChat> = Vec::new();
    let empty = Vec::new();
    for u in updates
        .get("result")
        .and_then(|x| x.as_array())
        .unwrap_or(&empty)
        .iter()
        .rev()
    {
        let chat = ["message", "channel_post", "my_chat_member"]
            .iter()
            .find_map(|k| u.get(*k).and_then(|m| m.get("chat")));
        let Some(c) = chat else { continue };
        let Some(id) = c.get("id").map(|x| x.to_string()) else {
            continue;
        };
        if out.iter().any(|x| x.id == id) {
            continue;
        }
        let s = |k: &str| c.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let name = [
            s("title"),
            [s("first_name"), s("last_name")]
                .join(" ")
                .trim()
                .to_string(),
            s("username"),
        ]
        .into_iter()
        .find(|x| !x.is_empty())
        .unwrap_or_else(|| id.clone());
        out.push(TelegramChat {
            id,
            name,
            kind: s("type"),
        });
    }
    out
}

/// A browser's push subscription, as `PushSubscription.toJSON()` gives it.
pub type PushSubscription = serde_json::Value;

/// Whether a failed push means the subscription is gone for good (the browser unsubscribed).
#[derive(Debug)]
pub enum PushError {
    Gone,
    Other(NotifyError),
}

/// The VAPID key pair identifying this server to push services.
pub struct Vapid(web_push_native::jwt_simple::algorithms::ES256KeyPair);

impl Vapid {
    pub fn generate() -> Self {
        Self(web_push_native::jwt_simple::algorithms::ES256KeyPair::generate())
    }
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        web_push_native::jwt_simple::algorithms::ES256KeyPair::from_bytes(b)
            .ok()
            .map(Self)
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        self.0.to_bytes()
    }
    /// The public key in the form `pushManager.subscribe({applicationServerKey})` expects (base64url).
    pub fn public_key(&self) -> String {
        use base64ct::{Base64UrlUnpadded, Encoding};
        Base64UrlUnpadded::encode_string(&{
            use web_push_native::jwt_simple::prelude::ECDSAP256PublicKeyLike;
            self.0.public_key().public_key().to_bytes_uncompressed()
        })
    }
}

/// The encrypted, VAPID-signed HTTP request for one push message.
pub fn push_request(
    vapid: &Vapid,
    contact: &str,
    sub: &PushSubscription,
    title: &str,
    text: &str,
) -> Result<http::Request<Vec<u8>>, NotifyError> {
    use web_push_native::WebPushBuilder;
    let builder: WebPushBuilder = serde_json::from_value(sub.clone())
        .map_err(|e| NotifyError::Refused(format!("bad subscription: {e}")))?;
    let body = format::push_payload(title, text);
    builder
        .with_valid_duration(std::time::Duration::from_secs(12 * 3600))
        .with_vapid(&vapid.0, contact)
        .build(body)
        .map_err(|e| NotifyError::Refused(e.to_string()))
}

/// Send one encrypted push message to a browser subscription.
pub async fn web_push(
    http: &reqwest::Client,
    vapid: &Vapid,
    contact: &str,
    sub: &PushSubscription,
    title: &str,
    text: &str,
) -> Result<(), PushError> {
    let req = push_request(vapid, contact, sub, title, text).map_err(PushError::Other)?;
    let (parts, body) = req.into_parts();
    let mut r = http.post(parts.uri.to_string()).body(body);
    for (k, v) in parts.headers.iter() {
        r = r.header(k.as_str(), v.as_bytes());
    }
    let resp = r
        .send()
        .await
        .map_err(|e| PushError::Other(NotifyError::Network(e.without_url().to_string())))?;
    match resp.status().as_u16() {
        200..=299 => Ok(()),
        404 | 410 => Err(PushError::Gone),
        s => Err(PushError::Other(NotifyError::Refused(format!(
            "push service answered HTTP {s}"
        )))),
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trip_and_debug_hides_secrets() {
        let c: ChannelConfig =
            serde_json::from_str(r#"{"kind":"telegram","bot_token":"t","chat_id":"1"}"#).unwrap();
        assert_eq!(c.kind(), "telegram");
        assert_eq!(format!("{c:?}"), "ChannelConfig::telegram { .. }");
    }

    #[test]
    fn vapid_key_round_trip() {
        let k = Vapid::generate();
        let again = Vapid::from_bytes(&k.to_bytes()).unwrap();
        assert_eq!(k.public_key(), again.public_key());
        // 65-byte uncompressed P-256 point, base64url without padding.
        assert_eq!(k.public_key().len(), 87);
    }

    #[test]
    fn push_request_decrypts_with_the_browser_key() {
        use base64ct::{Base64UrlUnpadded, Encoding};
        use web_push_native::p256;
        use web_push_native::p256::elliptic_curve::sec1::ToSec1Point;
        // What a browser holds, and the subscription JSON it hands over.
        let ua_secret = p256::SecretKey::from_bytes(&[7u8; 32].into()).unwrap();
        let auth: [u8; 16] = *b"0123456789abcdef";
        let sub = serde_json::json!({
            "endpoint": "https://push.example.net/send/abc",
            "expirationTime": null,
            "keys": {
                "p256dh": Base64UrlUnpadded::encode_string(&ua_secret.public_key().to_sec1_point(false).to_bytes()),
                "auth": Base64UrlUnpadded::encode_string(&auth),
            }
        });
        let k = Vapid::generate();
        let req = push_request(
            &k,
            "mailto:noreply@sealpilot.invalid",
            &sub,
            "SealPilot",
            "交易提醒",
        )
        .unwrap();
        assert_eq!(req.uri().to_string(), "https://push.example.net/send/abc");
        assert_eq!(req.headers()["content-encoding"], "aes128gcm");
        let authz = req.headers()["authorization"].to_str().unwrap();
        assert!(
            authz.starts_with("vapid t=") && authz.contains(&format!("k={}", k.public_key())),
            "{authz}"
        );
        let plain = web_push_native::decrypt(req.into_body(), &ua_secret, &auth).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(v["body"], "交易提醒");
    }

    #[tokio::test]
    async fn email_rejects_bad_input_before_connecting() {
        let c = HttpChannel::new(ChannelConfig::Email {
            smtp_host: "smtp.invalid".into(),
            smtp_port: "abc".into(),
            username: "u".into(),
            password: "p".into(),
            from: "a@b.c".into(),
            to: "d@e.f".into(),
        });
        let e = c.send("t", "x").await.unwrap_err();
        assert!(e.to_string().contains("port"), "{e}");
    }

    #[test]
    fn telegram_chats_from_updates() {
        let up = serde_json::json!({"ok": true, "result": [
            {"update_id": 1, "message": {"chat": {"id": 42, "type": "private", "first_name": "Ada", "last_name": "L"}}},
            {"update_id": 2, "message": {"chat": {"id": -100123, "type": "supergroup", "title": "Desk"}}},
            {"update_id": 3, "message": {"chat": {"id": 42, "type": "private", "first_name": "Ada"}}},
        ]});
        let c = telegram_chats(&up);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].id.as_str(), c[0].name.as_str()), ("42", "Ada"));
        assert_eq!(
            (c[1].id.as_str(), c[1].name.as_str(), c[1].kind.as_str()),
            ("-100123", "Desk", "supergroup")
        );
    }

    #[test]
    fn resend_config() {
        let c: ChannelConfig =
            serde_json::from_str(r#"{"kind":"resend","api_key":"k","from":"a@b.c","to":"d@e.f"}"#)
                .unwrap();
        assert_eq!(c.kind(), "resend");
        assert_eq!(format!("{c:?}"), "ChannelConfig::resend { .. }");
    }

    #[test]
    fn requests_per_kind() {
        let t = http_request(
            &ChannelConfig::Telegram {
                bot_token: "1:test".into(),
                chat_id: "42".into(),
            },
            "T",
            "x",
        )
        .unwrap();
        assert_eq!(t.url, "https://api.telegram.org/bot1:test/sendMessage");
        let v: serde_json::Value = serde_json::from_slice(&t.body).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"chat_id": "42", "text": "T\nx", "disable_web_page_preview": true})
        );
        assert!(!format!("{t:?}").contains("1:test"));
        let s = http_request(
            &ChannelConfig::Serverchan {
                send_key: "k1".into(),
            },
            "",
            "a b&c",
        )
        .unwrap();
        assert_eq!(s.url, "https://sctapi.ftqq.com/k1.send");
        assert_eq!(
            String::from_utf8(s.body).unwrap(),
            "title=a+b%26c&desp=a+b%26c"
        );
        let p = http_request(&ChannelConfig::Pushplus { token: "pt".into() }, "", "x").unwrap();
        let v: serde_json::Value = serde_json::from_slice(&p.body).unwrap();
        assert_eq!(
            (v["token"].as_str(), v["title"].as_str()),
            (Some("pt"), Some("SealPilot"))
        );
        let r = http_request(
            &ChannelConfig::Resend {
                api_key: "rk".into(),
                from: " a@b.c ".into(),
                to: "d@e.f; g@h.i,".into(),
            },
            "",
            "x",
        )
        .unwrap();
        assert!(r
            .headers
            .contains(&("authorization".into(), "Bearer rk".into())));
        let v: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(v["to"], serde_json::json!(["d@e.f", "g@h.i"]));
        assert_eq!(v["from"], "a@b.c");
        assert!(http_request(
            &ChannelConfig::Email {
                smtp_host: "h".into(),
                smtp_port: "1".into(),
                username: "u".into(),
                password: "p".into(),
                from: "a@b.c".into(),
                to: "d@e.f".into()
            },
            "",
            ""
        )
        .is_none());
    }

    #[test]
    fn responses() {
        assert!(check_response("telegram", 200, "{}").is_ok());
        let e = check_response("discord", 400, r#"{"message":"bad"}"#).unwrap_err();
        assert_eq!(
            e.to_string(),
            "the channel refused the message: HTTP 400 bad"
        );
        assert!(check_response("wecom", 200, r#"{"errcode":93000}"#).is_err());
        assert!(check_response("wecom", 200, r#"{"errcode":0}"#).is_ok());
        assert!(check_response("pushplus", 200, r#"{"code":500}"#).is_err());
        assert!(check_response("pushplus", 200, r#"{"code":200}"#).is_ok());
        assert!(check_response("telegram", 200, r#"{"code":5}"#).is_ok());
    }

    #[test]
    fn email_subject_and_body() {
        let m = email_message("a@b.c", "d@e.f", "", "hi").unwrap();
        let f = String::from_utf8(m.formatted()).unwrap();
        assert!(f.contains("Subject: SealPilot"), "{f}");
    }

    #[test]
    fn push_payload_carries_the_route_a_tap_opens() {
        let text = "BTC short closed (main). Write two lines.\nhttps://x.org/#trades/t/3/BTC/short/1700000000000";
        let v: serde_json::Value =
            serde_json::from_str(&format::push_payload("SealPilot", text)).unwrap();
        assert_eq!(v["url"], "/#trades/t/3/BTC/short/1700000000000");
        assert_eq!(v["body"], text);
        let v: serde_json::Value =
            serde_json::from_str(&format::push_payload("Rule", "No stop on BTC long")).unwrap();
        assert!(v.get("url").is_none());
        assert_eq!(
            format::push_route("see https://x.org/docs and https://x.org/#live/plan/1/ETH/long/5"),
            Some("#live/plan/1/ETH/long/5")
        );
        assert_eq!(format::push_route("https://x.org/#<script>"), None);
        assert_eq!(format::push_route("https://x.org/#"), None);
    }

    #[test]
    fn truncate_counts_characters() {
        assert_eq!(truncate("交易监控", 2), "交易");
    }
}
