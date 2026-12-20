//! Credentials, read only from (a) the environment, (b) `~/.config/sealpilot-eval/keys.env`, which the owner
//! creates (mode 600), or (c) for Anthropic, the `ant` CLI sign-in. Values are never printed, logged or
//! written anywhere; only the name of the source is shown.

use std::collections::HashMap;
use std::path::PathBuf;

pub const NAMES: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "DEEPSEEK_API_KEY",
    "GEMINI_API_KEY",
    "OPENAI_COMPAT_BASE_URL",
];

pub fn keys_file() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/sealpilot-eval/keys.env"))
}

/// A secret value that does not show itself in `Debug` output.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

#[derive(Default)]
pub struct Creds {
    values: HashMap<String, (Secret, &'static str)>,
    /// Problems with the keys file (mode), shown without values.
    pub warnings: Vec<String>,
}

/// `NAME=value` lines; `#` comments, blank lines and an `export ` prefix are allowed; quotes are stripped.
pub fn parse(text: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let l = l.strip_prefix("export ").unwrap_or(l);
        let Some((k, v)) = l.split_once('=') else {
            continue;
        };
        let v = v.trim();
        let v = v
            .strip_prefix('"')
            .and_then(|x| x.strip_suffix('"'))
            .or_else(|| v.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
            .unwrap_or(v);
        if !v.is_empty() {
            m.insert(k.trim().to_string(), v.to_string());
        }
    }
    m
}

impl Creds {
    pub fn load() -> Creds {
        let mut c = Creds::default();
        if let Some(p) = keys_file().filter(|p| p.exists()) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(md) = std::fs::metadata(&p) {
                    if md.permissions().mode() & 0o077 != 0 {
                        c.warnings.push(format!(
                            "{} is readable by other users: run chmod 600 on it",
                            p.display()
                        ));
                    }
                }
            }
            if let Ok(text) = std::fs::read_to_string(&p) {
                for (k, v) in parse(&text) {
                    if NAMES.contains(&k.as_str()) {
                        c.values.insert(k, (Secret(v), "keys.env"));
                    }
                }
            }
        }
        // The environment wins over the file.
        for n in NAMES {
            if let Ok(v) = std::env::var(n) {
                if !v.trim().is_empty() {
                    c.values
                        .insert(n.to_string(), (Secret(v.trim().to_string()), "environment"));
                }
            }
        }
        c
    }

    pub fn get(&self, name: &str) -> Option<Secret> {
        self.values.get(name).map(|(s, _)| s.clone())
    }

    /// Where a value comes from, or `None`.
    pub fn source(&self, name: &str) -> Option<&'static str> {
        self.values.get(name).map(|(_, s)| *s)
    }

    /// Whether the `ant` CLI is installed (its sign-in is used for Anthropic when no key is set).
    pub fn ant_cli() -> bool {
        std::process::Command::new("ant")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// A short-lived access token from the `ant` sign-in, held in memory only.
    pub fn ant_token() -> Option<Secret> {
        let out = std::process::Command::new("ant")
            .args(["auth", "print-credentials", "--access-token"])
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        let t = String::from_utf8(out.stdout).ok()?.trim().to_string();
        (out.status.success() && !t.is_empty()).then_some(Secret(t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_env_lines_and_hides_values() {
        let m = parse(
            "# keys\nexport ANTHROPIC_API_KEY=\"abc\"\n\nDEEPSEEK_API_KEY='x y'\nBAD\nEMPTY=\n",
        );
        assert_eq!(m["ANTHROPIC_API_KEY"], "abc");
        assert_eq!(m["DEEPSEEK_API_KEY"], "x y");
        assert!(!m.contains_key("EMPTY"));
        assert_eq!(format!("{:?}", Secret("abc".into())), "Secret(..)");
    }
}
