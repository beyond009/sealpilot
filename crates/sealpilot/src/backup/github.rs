//! Backups as assets of one release in a private GitHub repository the owner names, with a fine-grained token
//! (Contents: read and write on that repository only). The token is sealed in `settings` like every other
//! secret, only ever placed in the Authorization header, and scrubbed from every error. Requests go through
//! [`Transport`] so tests use a fake GitHub.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde::Deserialize;

pub const API: &str = "https://api.github.com";
pub const UPLOADS: &str = "https://uploads.github.com";
pub const DEFAULT_TAG: &str = "sealpilot-backups";

/// A GitHub token: never printed, wiped on drop.
pub struct Token(String);

impl Token {
    pub fn new(s: impl Into<String>) -> Token {
        Token(s.into())
    }
    fn expose(&self) -> &str {
        &self.0
    }
    /// `s` with the token (if it appears) replaced.
    pub fn scrub(&self, s: &str) -> String {
        if self.0.len() >= 4 {
            s.replace(&self.0, "[redacted]")
        } else {
            s.to_string()
        }
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token([redacted])")
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

/// `owner/name`.
pub fn valid_repo(s: &str) -> bool {
    let ok = |p: &str| {
        !p.is_empty()
            && p.len() <= 100
            && p != "."
            && p != ".."
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    matches!(s.split_once('/'), Some((o, n)) if ok(o) && ok(n))
}

pub fn valid_tag(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && !s.starts_with('.')
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub fn valid_token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && s.bytes().all(|b| b.is_ascii_graphic())
}

pub struct Request {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Option<Vec<u8>>,
}

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

#[async_trait]
pub trait Transport: Send + Sync + 'static {
    async fn send(&self, req: Request) -> Result<Response>;
}

/// The real one: reqwest, https only, to GitHub's two hosts.
pub struct Reqwest {
    client: reqwest::Client,
}

impl Default for Reqwest {
    fn default() -> Self {
        Reqwest {
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(20))
                .timeout(Duration::from_secs(600))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_default(),
        }
    }
}

#[async_trait]
impl Transport for Reqwest {
    async fn send(&self, req: Request) -> Result<Response> {
        if !(req.url.starts_with(&format!("{API}/")) || req.url.starts_with(&format!("{UPLOADS}/")))
        {
            bail!("refused: not a GitHub API address");
        }
        let method = reqwest::Method::from_bytes(req.method.as_bytes())?;
        let mut b = self.client.request(method, &req.url);
        for (k, v) in req.headers {
            b = b.header(k, v);
        }
        if let Some(body) = req.body {
            b = b.body(body);
        }
        // reqwest's error text names the URL, never a header.
        let r = b
            .send()
            .await
            .map_err(|e| anyhow!("GitHub unreachable: {}", e.without_url()))?;
        let status = r.status().as_u16();
        let body = r.bytes().await.map(|b| b.to_vec()).unwrap_or_default();
        Ok(Response { status, body })
    }
}

#[derive(Debug, Deserialize)]
struct Release {
    id: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub id: u64,
    pub name: String,
}

pub struct Client {
    pub transport: Arc<dyn Transport>,
    pub token: Token,
    pub repo: String,
}

impl Client {
    async fn call(
        &self,
        method: &'static str,
        url: String,
        body: Option<(Vec<u8>, &'static str)>,
    ) -> Result<Response> {
        let mut headers = vec![
            ("Authorization", format!("Bearer {}", self.token.expose())),
            ("Accept", "application/vnd.github+json".to_string()),
            ("X-GitHub-Api-Version", "2022-11-28".to_string()),
            ("User-Agent", "sealpilot-backup".to_string()),
        ];
        let body = body.map(|(b, ct)| {
            headers.push(("Content-Type", ct.to_string()));
            b
        });
        let r = self
            .transport
            .send(Request {
                method,
                url,
                headers,
                body,
            })
            .await
            .map_err(|e| anyhow!("{}", self.token.scrub(&format!("{e:#}"))))?;
        Ok(r)
    }

    /// An error for an unexpected answer: the status and GitHub's message, scrubbed.
    fn fail(&self, what: &str, r: &Response) -> anyhow::Error {
        #[derive(Deserialize)]
        struct Msg {
            message: Option<String>,
        }
        let msg = serde_json::from_slice::<Msg>(&r.body)
            .ok()
            .and_then(|m| m.message)
            .unwrap_or_default();
        let msg: String = self.token.scrub(&msg).chars().take(200).collect();
        let hint = match r.status {
            401 => " (the token is wrong or expired)",
            403 | 404 => " (check the repository name and that the token may write its contents)",
            422 if what == "create the release" => {
                " (a new repository needs one commit first: add a README)"
            }
            _ => "",
        };
        anyhow!(
            "GitHub: {what}: HTTP {}{hint}{}",
            r.status,
            if msg.is_empty() {
                String::new()
            } else {
                format!(": {msg}")
            }
        )
    }

    /// The release that holds the backups, created (as a pre-release) if missing.
    pub async fn release(&self, tag: &str) -> Result<u64> {
        let r = self
            .call(
                "GET",
                format!("{API}/repos/{}/releases/tags/{tag}", self.repo),
                None,
            )
            .await?;
        if r.status == 200 {
            return Ok(serde_json::from_slice::<Release>(&r.body)?.id);
        }
        if r.status != 404 {
            return Err(self.fail("find the release", &r));
        }
        let body = serde_json::json!({
            "tag_name": tag,
            "name": "SealPilot backups",
            "body": "Encrypted SealPilot backups (age). Managed by SealPilot: old assets are pruned.",
            "prerelease": true,
        });
        let r = self
            .call(
                "POST",
                format!("{API}/repos/{}/releases", self.repo),
                Some((serde_json::to_vec(&body)?, "application/json")),
            )
            .await?;
        if r.status != 201 {
            return Err(self.fail("create the release", &r));
        }
        Ok(serde_json::from_slice::<Release>(&r.body)?.id)
    }

    pub async fn assets(&self, release: u64) -> Result<Vec<Asset>> {
        let mut out = Vec::new();
        for page in 1..=10 {
            let r = self
                .call(
                    "GET",
                    format!(
                        "{API}/repos/{}/releases/{release}/assets?per_page=100&page={page}",
                        self.repo
                    ),
                    None,
                )
                .await?;
            if r.status != 200 {
                return Err(self.fail("list the assets", &r));
            }
            let batch: Vec<Asset> = serde_json::from_slice(&r.body)?;
            let n = batch.len();
            out.extend(batch);
            if n < 100 {
                break;
            }
        }
        Ok(out)
    }

    pub async fn upload(
        &self,
        release: u64,
        name: &str,
        bytes: Vec<u8>,
        content_type: &'static str,
    ) -> Result<()> {
        let r = self
            .call(
                "POST",
                format!(
                    "{UPLOADS}/repos/{}/releases/{release}/assets?name={name}",
                    self.repo
                ),
                Some((bytes, content_type)),
            )
            .await?;
        if r.status != 201 {
            return Err(self.fail(&format!("upload {name}"), &r));
        }
        Ok(())
    }

    pub async fn delete(&self, asset: &Asset) -> Result<()> {
        let r = self
            .call(
                "DELETE",
                format!("{API}/repos/{}/releases/assets/{}", self.repo, asset.id),
                None,
            )
            .await?;
        if r.status != 204 && r.status != 404 {
            return Err(self.fail(&format!("delete {}", asset.name), &r));
        }
        Ok(())
    }
}

/// Uploads the backup and its sidecar to the release `tag`, then prunes the release's backups by the same
/// retention as the local folder. Returns how many backups were pruned.
pub async fn push(c: &Client, tag: &str, files: &[(String, Vec<u8>)]) -> Result<usize> {
    let release = c.release(tag).await?;
    let existing = c.assets(release).await?;
    for (name, bytes) in files {
        // A retry of the same backup replaces its half-uploaded asset.
        for a in existing.iter().filter(|a| &a.name == name) {
            c.delete(a).await?;
        }
        let ct = if name.ends_with(super::archive::SIDECAR_EXT) {
            "application/json"
        } else {
            "application/octet-stream"
        };
        c.upload(release, name, bytes.clone(), ct).await?;
    }
    let assets = c.assets(release).await?;
    let backups: Vec<(String, chrono::DateTime<chrono::Utc>)> = assets
        .iter()
        .filter_map(|a| super::archive::parse_name(&a.name).map(|t| (a.name.clone(), t)))
        .collect();
    let gone = super::retention::to_delete(&backups, super::retention::POLICY);
    for name in &gone {
        let side = format!("{name}{}", super::archive::SIDECAR_EXT);
        for a in assets.iter().filter(|a| &a.name == name || a.name == side) {
            c.delete(a).await?;
        }
    }
    Ok(gone.len())
}
