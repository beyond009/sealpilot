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

#[async_trait]
impl Channel for HttpChannel {
    async fn send(&self, title: &str, text: &str) -> Result<(), NotifyError> {
        use serde_json::json;
        let body = if title.is_empty() {
            text.to_string()
        } else {
            format!("{title}\n{text}")
        };
        let req = match &self.cfg {
            ChannelConfig::Telegram { bot_token, chat_id } => self
                .http
                .post(format!("https://api.telegram.org/bot{bot_token}/sendMessage"))
                .json(&json!({"chat_id": chat_id, "text": truncate(&body, 4000), "disable_web_page_preview": true})),
            ChannelConfig::Discord { webhook_url } => self.http.post(webhook_url).json(&json!({"content": truncate(&body, 1900)})),
            ChannelConfig::Wecom { webhook_url } => {
                self.http.post(webhook_url).json(&json!({"msgtype": "text", "text": {"content": truncate(&body, 2000)}}))
            }
            ChannelConfig::Serverchan { send_key } => self
                .http
                .post(format!("https://sctapi.ftqq.com/{send_key}.send"))
                .form(&[("title", truncate(if title.is_empty() { text } else { title }, 32)), ("desp", truncate(text, 4000))]),
            ChannelConfig::Pushplus { token } => self.http.post("https://www.pushplus.plus/send").json(
                &json!({"token": token, "title": truncate(if title.is_empty() { "SealPilot" } else { title }, 100), "content": truncate(text, 4000), "template": "txt"}),
            ),
        };
        // Errors are reported without the URL: it may contain the token.
        let r = req
            .send()
            .await
            .map_err(|e| NotifyError::Network(e.without_url().to_string()))?;
        let status = r.status();
        let text = r.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(NotifyError::Refused(format!(
                "HTTP {} {}",
                status.as_u16(),
                truncate(&text, 200)
            )));
        }
        // WeCom, ServerChan and PushPlus answer 200 with an error code in the body.
        let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let code = v
            .get("errcode")
            .or_else(|| v.get("code"))
            .and_then(|c| c.as_i64());
        match (&self.cfg, code) {
            (ChannelConfig::Wecom { .. } | ChannelConfig::Serverchan { .. }, Some(c)) if c != 0 => {
                Err(NotifyError::Refused(truncate(&text, 200)))
            }
            (ChannelConfig::Pushplus { .. }, Some(c)) if c != 200 => {
                Err(NotifyError::Refused(truncate(&text, 200)))
            }
            _ => Ok(()),
        }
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
    fn truncate_counts_characters() {
        assert_eq!(truncate("交易监控", 2), "交易");
    }
}
