//! `acme.ntfy`: an example channel plugin.
//!
//! Formats a notification for [ntfy](https://ntfy.sh) and posts it to the
//! configured topic with `http.fetch`.
//!
//! Permissions: `net:<server host>` (the manifest grants `net:ntfy.sh`). The
//! topic name works as a password on public ntfy servers; keep it long and
//! random.

use sealpilot_plugin::prelude::*;
use serde::Deserialize;

/// Plugin configuration.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// `https://` base URL of the ntfy server.
    pub server: String,
    /// Topic name, `[A-Za-z0-9_-]{1,64}`.
    pub topic: String,
    /// Send the body as Markdown.
    pub markdown: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            server: "https://ntfy.sh".into(),
            topic: String::new(),
            markdown: false,
        }
    }
}

/// Replaces control characters, so a title stays one header line.
fn one_line(s: &str, max_chars: usize) -> String {
    let line: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max_chars)
        .collect();
    line.trim().to_string()
}

/// Builds the ntfy request for a notification.
pub fn format(config: &Config, n: &Notification) -> Result<Request> {
    let topic = config.topic.as_str();
    if topic.is_empty()
        || topic.len() > 64
        || !topic
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(Error::invalid("topic must be 1-64 of [A-Za-z0-9_-]"));
    }
    let server = config.server.trim_end_matches('/');
    if !server.starts_with("https://") {
        return Err(Error::invalid("server must be an https:// URL"));
    }
    let (priority, tags) = match n.severity {
        Severity::Info => ("3", "information_source"),
        Severity::Warn => ("4", "warning"),
        Severity::Critical => ("5", "rotating_light"),
    };
    let mut body = n.body.trim().to_string();
    if body.is_empty() {
        body = n.title.clone();
    }
    let mut req = Request::post(format!("{server}/{topic}"), body.into_bytes())
        .header("Title", one_line(&n.title, 200))
        .header("Priority", priority)
        .header("Tags", tags);
    if let Some(link) = n.link.as_deref().filter(|l| l.starts_with("https://")) {
        req = req.header("Click", one_line(link, 2000));
    }
    if config.markdown {
        req = req.header("Markdown", "yes");
    }
    Ok(req)
}

pub struct Ntfy {
    config: Config,
}

impl Plugin for Ntfy {
    type Config = Config;

    fn new(config: Config) -> Result<Self> {
        Ok(Ntfy { config })
    }
}

impl Channel for Ntfy {
    fn deliver(&mut self, notification: Notification) -> Result<()> {
        let request = format(&self.config, &notification)?;
        let response = http::fetch(&request)?;
        if !response.is_success() {
            return Err(Error::unavailable(format!(
                "ntfy answered {}",
                response.status
            )));
        }
        sp_log!(debug, "delivered to ntfy ({} bytes)", request.body.len());
        Ok(())
    }
}

sealpilot_plugin::export_channel!(Ntfy);

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(topic: &str) -> Config {
        Config {
            topic: topic.into(),
            ..Config::default()
        }
    }

    #[test]
    fn formats_a_warning() {
        let mut n = Notification::new(Severity::Warn, "Stop\nmissed", "BTC long has no stop");
        n.link = Some("https://sealpilot.example/live".into());
        let r = format(&cfg("alerts_1"), &n).unwrap();
        assert_eq!(r.url, "https://ntfy.sh/alerts_1");
        assert_eq!(r.header_value("title"), Some("Stop missed"));
        assert_eq!(r.header_value("priority"), Some("4"));
        assert_eq!(
            r.header_value("click"),
            Some("https://sealpilot.example/live")
        );
        assert_eq!(r.body, b"BTC long has no stop");
    }

    #[test]
    fn rejects_bad_topics_and_servers() {
        let n = Notification::new(Severity::Info, "t", "b");
        assert!(format(&cfg(""), &n).is_err());
        assert!(format(&cfg("a/b"), &n).is_err());
        let mut c = cfg("ok");
        c.server = "http://ntfy.sh".into();
        assert!(format(&c, &n).is_err());
    }
}
