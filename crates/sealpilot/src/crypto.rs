//! AES-256-GCM sealing of stored secrets. Each value is bound to its row by associated data,
//! so a sealed value copied into another row does not open.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{anyhow, Result};
use base64::Engine;
use rand::TryRng;

const PREFIX: &str = "v1.";

pub struct Sealer {
    cipher: Aes256Gcm,
}

impl Sealer {
    pub fn new(key: &[u8; 32]) -> Self {
        Self {
            cipher: Aes256Gcm::new(key.into()),
        }
    }

    pub fn seal(&self, context: &str, plain: &[u8]) -> Result<String> {
        let mut nonce = [0u8; 12];
        rand::rngs::SysRng
            .try_fill_bytes(&mut nonce)
            .expect("os rng");
        let ct = self
            .cipher
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: plain,
                    aad: context.as_bytes(),
                },
            )
            .map_err(|_| anyhow!("encryption failed"))?;
        let mut out = nonce.to_vec();
        out.extend(ct);
        Ok(format!(
            "{PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(out)
        ))
    }

    pub fn open(&self, context: &str, sealed: &str) -> Result<Vec<u8>> {
        let raw = sealed
            .strip_prefix(PREFIX)
            .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
            .filter(|r| r.len() > 12)
            .ok_or_else(|| anyhow!("not a sealed value"))?;
        let (nonce, ct) = raw.split_at(12);
        let nonce = Nonce::try_from(nonce).expect("12-byte nonce");
        self.cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: ct,
                    aad: context.as_bytes(),
                },
            )
            .map_err(|_| anyhow!("cannot open a stored secret: wrong master key or damaged data"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let s = Sealer::new(&[7; 32]);
        let sealed = s.seal("account:1", b"hello").unwrap();
        assert!(!sealed.contains("hello"));
        assert_eq!(s.open("account:1", &sealed).unwrap(), b"hello");
    }

    #[test]
    fn other_context_or_key_fails() {
        let s = Sealer::new(&[7; 32]);
        let sealed = s.seal("account:1", b"hello").unwrap();
        assert!(s.open("account:2", &sealed).is_err());
        assert!(Sealer::new(&[8; 32]).open("account:1", &sealed).is_err());
    }

    #[test]
    fn nonces_differ() {
        let s = Sealer::new(&[7; 32]);
        assert_ne!(s.seal("c", b"x").unwrap(), s.seal("c", b"x").unwrap());
    }
}
