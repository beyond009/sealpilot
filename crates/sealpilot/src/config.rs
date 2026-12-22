//! Settings from the environment. Nothing here is ever logged except paths and the bind address.

use anyhow::{bail, Context, Result};
use base64::Engine;
use rand::TryRng;
use std::path::{Path, PathBuf};

pub struct Config {
    pub bind: String,
    pub data_dir: PathBuf,
    pub master_key: [u8; 32],
    /// Mark the session cookie Secure (set when the UI is served over HTTPS).
    pub secure_cookie: bool,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let bind = std::env::var("SEALPILOT_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
        let data_dir = data_dir_from_env();
        std::fs::create_dir_all(&data_dir)
            .with_context(|| format!("create {}", data_dir.display()))?;
        let master_key = match std::env::var("SEALPILOT_MASTER_KEY") {
            Ok(v) if !v.trim().is_empty() => {
                decode_key(v.trim()).context("SEALPILOT_MASTER_KEY")?
            }
            _ => {
                let path = PathBuf::from(
                    std::env::var("SEALPILOT_MASTER_KEY_FILE")
                        .unwrap_or_else(|_| "secrets/master.key".into()),
                );
                load_or_create_key(&path)?
            }
        };
        let secure_cookie = matches!(
            std::env::var("SEALPILOT_SECURE_COOKIE").as_deref(),
            Ok("1" | "true" | "yes")
        );
        Ok(Self {
            bind,
            data_dir,
            master_key,
            secure_cookie,
        })
    }
}

/// The upstream repository: the default answer to "where is the source?" (AGPL-3.0 §13).
pub const DEFAULT_SOURCE_URL: &str = "https://github.com/beyond009/sealpilot";

/// `SEALPILOT_SOURCE_URL`: where network users get the source of the running version. Someone running a modified
/// SealPilot points it at their own source; unset or not a plain http(s) address, it is the upstream repository.
/// The UI links to it from the sign-in page and the app (GET /api/session `source_url`).
pub fn source_url() -> String {
    valid_source_url(std::env::var("SEALPILOT_SOURCE_URL").ok().as_deref())
}

fn valid_source_url(v: Option<&str>) -> String {
    match v.map(str::trim) {
        Some(u)
            if u.len() <= 512
                && (u.starts_with("https://") || u.starts_with("http://"))
                && u.len() > "https://".len()
                && !u
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control() || "\"'<>".contains(c)) =>
        {
            u.to_string()
        }
        _ => DEFAULT_SOURCE_URL.to_string(),
    }
}

/// `SEALPILOT_DATA_DIR`, default `data`.
pub fn data_dir_from_env() -> PathBuf {
    PathBuf::from(std::env::var("SEALPILOT_DATA_DIR").unwrap_or_else(|_| "data".into()))
}

/// A key is base64 of 32 bytes, or 64 hex digits (what a hosting platform's secret generator can produce).
fn decode_key(s: &str) -> Result<[u8; 32]> {
    if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut key = [0u8; 32];
        for (i, pair) in s.as_bytes().chunks(2).enumerate() {
            let pair = std::str::from_utf8(pair)?;
            key[i] = u8::from_str_radix(pair, 16)?;
        }
        return Ok(key);
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(s)
        .context("not base64")?;
    raw.try_into()
        .map_err(|_| anyhow::anyhow!("must be 32 bytes, base64-encoded (openssl rand -base64 32)"))
}

/// Read the master key file, or create one with a random key on first start.
fn load_or_create_key(path: &Path) -> Result<[u8; 32]> {
    if path.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path)?.permissions().mode();
            if mode & 0o077 != 0 {
                bail!(
                    "{} is readable by other users: chmod 600 it",
                    path.display()
                );
            }
        }
        return decode_key(std::fs::read_to_string(path)?.trim())
            .with_context(|| path.display().to_string());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut key = [0u8; 32];
    rand::rngs::SysRng.try_fill_bytes(&mut key).expect("os rng");
    let text = base64::engine::general_purpose::STANDARD.encode(key);
    write_private(path, &text)?;
    tracing::warn!(
        "created a new master key at {}; back it up separately from the data folder: without it stored API keys cannot be read",
        path.display()
    );
    Ok(key)
}

fn write_private(path: &Path, text: &str) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(text.as_bytes())?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, text)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_then_reloads_the_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("k/master.key");
        let a = load_or_create_key(&p).unwrap();
        let b = load_or_create_key(&p).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn rejects_short_key() {
        assert!(decode_key("c2hvcnQ=").is_err());
    }

    #[test]
    fn hex_and_base64_give_the_same_key() {
        let hex = "00ff".repeat(16);
        let b64 = base64::engine::general_purpose::STANDARD.encode([0u8, 0xff].repeat(16));
        assert_eq!(decode_key(&hex).unwrap(), decode_key(&b64).unwrap());
    }
}

#[cfg(test)]
mod source_url_tests {
    use super::{valid_source_url, DEFAULT_SOURCE_URL};

    #[test]
    fn source_url_is_a_plain_http_address_or_the_default() {
        assert_eq!(
            valid_source_url(Some("https://git.example.com/me/sealpilot")),
            "https://git.example.com/me/sealpilot"
        );
        assert_eq!(
            valid_source_url(Some(" http://10.0.0.2/src.tar.gz ")),
            "http://10.0.0.2/src.tar.gz"
        );
        for bad in [
            None,
            Some(""),
            Some("javascript:alert(1)"),
            Some("ftp://x"),
            Some("https://a b"),
            Some("https://"),
            Some("https://x\"y"),
        ] {
            assert_eq!(valid_source_url(bad), DEFAULT_SOURCE_URL, "{bad:?}");
        }
        assert_eq!(
            valid_source_url(Some(&format!("https://{}", "a".repeat(600)))),
            DEFAULT_SOURCE_URL
        );
    }
}
