//! Who may use which secret, and held (short-lived, in-memory) secrets.
//!
//! Every facility that attaches a secret (egress, SMTP, Web Push) resolves the [`SecretRef`] through
//! [`load_for`], which decides by the ref's scope:
//!
//! - `exchange/…` and `llm/…`: the manifest permission (`secrets:sign:exchange`, `secrets:llm`);
//! - `adopted/…`: a sealed column of an adopted app table, usable only by the plugin that owns the row (see
//!   [`crate::adopt`]);
//! - `held/<plugin>/<handle>`: a value the plugin handed to [`crate::VaultHandle::hold`], usable only by that
//!   plugin and only while the [`HeldSecret`] lives.
//!
//! Anything else is denied and audited.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use crate::ctx::{lock, Ctx};
use crate::error::{KernelError, Result};
use crate::vault::{SecretBytes, SecretRef};

/// Held secrets of every kernel in the process, by path. Paths carry 128 random bits, so kernels never collide.
static HELD: LazyLock<Mutex<HashMap<String, SecretBytes>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// A secret the plugin received (for example a bot token typed into a setup form, before it is stored) and
/// handed to the kernel. The plugin drops its own copy and attaches the secret by [`HeldSecret::secret_ref`]
/// like any stored one. Released when this guard is dropped.
pub struct HeldSecret {
    r: SecretRef,
}

impl HeldSecret {
    pub(crate) fn new(plugin: &str, bytes: Vec<u8>) -> HeldSecret {
        use rand::TryRng;
        let mut h = [0u8; 16];
        rand::rngs::SysRng.try_fill_bytes(&mut h).expect("os rng");
        let path = format!("held/{plugin}/{}", hex::encode(h));
        lock(&HELD).insert(path.clone(), SecretBytes::new(bytes));
        HeldSecret {
            r: SecretRef::new(path),
        }
    }

    pub fn secret_ref(&self) -> SecretRef {
        self.r.clone()
    }
}

impl Drop for HeldSecret {
    fn drop(&mut self) {
        lock(&HELD).remove(self.r.path());
    }
}

impl std::fmt::Debug for HeldSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HeldSecret({})", self.r)
    }
}

fn load_held(ctx: &Ctx, r: &SecretRef) -> Result<SecretBytes> {
    let mut parts = r.path().splitn(3, '/');
    let (_, owner) = (parts.next(), parts.next().unwrap_or(""));
    if owner != ctx.id() {
        return Err(ctx.deny(format!("secrets:{}", r.scope())));
    }
    lock(&HELD)
        .get(r.path())
        .map(|s| SecretBytes::new(s.expose().to_vec()))
        .ok_or_else(|| KernelError::Unavailable("that held secret was released".into()).into())
}

/// Loads the secret behind `r` for `ctx`, after checking that this plugin may use it. Returns the secret and
/// the audit label of the use. The caller records the use once the request is actually made.
pub(crate) async fn load_for(ctx: &Ctx, r: &SecretRef) -> Result<(SecretBytes, String)> {
    match r.scope() {
        "held" => Ok((load_held(ctx, r)?, "secrets:held".to_string())),
        "adopted" => {
            let label = crate::adopt::authorize(ctx, r).await?;
            let k = ctx.kernel()?;
            Ok((k.secrets.load(r).await?, label))
        }
        _ => {
            let Some(perm) = r.permission() else {
                return Err(ctx.deny(format!("secrets:{}", r.scope())));
            };
            ctx.require(&perm)?;
            let k = ctx.kernel()?;
            Ok((k.secrets.load(r).await?, perm.to_string()))
        }
    }
}

/// Replaces every occurrence of `secret` (and of its URL-encoded form) in `text` with `[redacted]`. Used on
/// response bodies and error text, so a service that echoes a credential cannot hand it to the plugin.
pub(crate) fn scrub(text: &str, secret: &[u8]) -> String {
    let Ok(s) = std::str::from_utf8(secret) else {
        return text.to_string();
    };
    if s.len() < 4 {
        return text.to_string();
    }
    let mut out = text.replace(s, "[redacted]");
    let enc =
        percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string();
    if enc != s {
        out = out.replace(&enc, "[redacted]");
    }
    out
}

/// [`scrub`] on bytes; non-UTF-8 bodies are checked byte-wise.
pub(crate) fn scrub_bytes(body: &[u8], secret: &[u8]) -> Vec<u8> {
    if secret.len() < 4 {
        return body.to_vec();
    }
    match std::str::from_utf8(body) {
        Ok(t) => scrub(t, secret).into_bytes(),
        Err(_) => {
            let mut out = Vec::with_capacity(body.len());
            let mut i = 0;
            while i < body.len() {
                if body[i..].starts_with(secret) {
                    out.extend_from_slice(b"[redacted]");
                    i += secret.len();
                } else {
                    out.push(body[i]);
                    i += 1;
                }
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_plain_and_encoded() {
        let t = scrub("bad token abc:DEF/x and abc%3ADEF%2Fx", b"abc:DEF/x");
        assert_eq!(t, "bad token [redacted] and [redacted]");
        assert_eq!(scrub("short", b"ab"), "short");
        assert_eq!(
            scrub_bytes(&[0xff, b's', b'e', b'c', b'r', 0xfe], b"secr"),
            b"\xff[redacted]\xfe".to_vec()
        );
    }
}
