//! Ed25519 signatures in the minisign format.
//!
//! Files written here are read by `minisign -V` (and by any minisign library):
//!
//! - public key: `untrusted comment: …` + base64(`Ed` ‖ key id (8) ‖ public key (32));
//! - secret key: minisign's 158-byte layout, *unencrypted* (`kdf_alg` = 0, what
//!   `minisign -G -W` writes), with the BLAKE2b-256 checksum;
//! - signature (`.minisig`): `untrusted comment`, base64(`ED` ‖ key id ‖ sig),
//!   `trusted comment`, base64(global sig).
//!
//! The signed digest is BLAKE2b-512 of the file (minisign's pre-hashed `ED`
//! mode). The global signature covers `sig ‖ trusted comment`, so the trusted
//! comment (which carries `sha256:`, `id:` and `version:` for packages) cannot be
//! changed without the key. Legacy non-pre-hashed `Ed` signatures verify too.
//!
//! Encrypted minisign secret keys (scrypt) are not supported: the marketplace
//! key lives in a GitHub environment secret, which is the protection layer.

use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use blake2::digest::consts::U32;
use blake2::{Blake2b, Blake2b512, Digest};
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use std::collections::BTreeMap;

const SIG_ALG: &[u8; 2] = b"Ed";
const SIG_ALG_PREHASHED: &[u8; 2] = b"ED";
const CHK_ALG: &[u8; 2] = b"B2";
const SECRET_KEY_LEN: usize = 158;

#[derive(Clone)]
pub struct SecretKey {
    pub key_id: [u8; 8],
    signing: SigningKey,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicKey {
    pub key_id: [u8; 8],
    verifying: VerifyingKey,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub untrusted_comment: String,
    pub prehashed: bool,
    pub key_id: [u8; 8],
    pub signature: [u8; 64],
    pub trusted_comment: String,
    pub global_signature: [u8; 64],
}

/// minisign shows key ids as the little-endian u64 in upper-case hex.
pub fn key_id_hex(id: &[u8; 8]) -> String {
    format!("{:016X}", u64::from_le_bytes(*id))
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|e| anyhow!("system randomness: {e}"))?;
    Ok(b)
}

fn checksum(key_id: &[u8; 8], sk64: &[u8; 64]) -> [u8; 32] {
    let mut h = Blake2b::<U32>::new();
    h.update(SIG_ALG);
    h.update(key_id);
    h.update(sk64);
    h.finalize().into()
}

/// Split a minisign file into (comment line, base64 payload line).
fn comment_and_payload(text: &str) -> Result<(Option<String>, String)> {
    let lines: Vec<&str> = text
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.trim().is_empty())
        .collect();
    match lines.as_slice() {
        [one] => Ok((None, one.trim().to_string())),
        [c, p, ..] => {
            let c = c
                .strip_prefix("untrusted comment: ")
                .ok_or_else(|| anyhow!("expected an `untrusted comment:` line"))?;
            Ok((Some(c.to_string()), p.trim().to_string()))
        }
        [] => bail!("empty key"),
    }
}

impl SecretKey {
    pub fn generate() -> Result<Self> {
        Ok(Self {
            key_id: random()?,
            signing: SigningKey::from_bytes(&random()?),
        })
    }

    pub fn public(&self) -> PublicKey {
        PublicKey {
            key_id: self.key_id,
            verifying: self.signing.verifying_key(),
        }
    }

    /// The minisign secret key file (unencrypted).
    pub fn to_minisign(&self) -> Result<String> {
        let sk64 = self.signing.to_keypair_bytes();
        let mut b = Vec::with_capacity(SECRET_KEY_LEN);
        b.extend_from_slice(SIG_ALG);
        b.extend_from_slice(&[0, 0]); // kdf_alg: none
        b.extend_from_slice(CHK_ALG);
        b.extend_from_slice(&random::<32>()?); // kdf salt (unused)
        b.extend_from_slice(&[0u8; 16]); // opslimit, memlimit (unused)
        b.extend_from_slice(&self.key_id);
        b.extend_from_slice(&sk64);
        b.extend_from_slice(&checksum(&self.key_id, &sk64));
        debug_assert_eq!(b.len(), SECRET_KEY_LEN);
        Ok(format!(
            "untrusted comment: minisign secret key {} (unencrypted; sp-plugin)\n{}\n",
            key_id_hex(&self.key_id),
            B64.encode(&b)
        ))
    }

    pub fn from_minisign(text: &str) -> Result<Self> {
        let (_, payload) = comment_and_payload(text)?;
        let b = B64
            .decode(payload.as_bytes())
            .context("secret key is not base64")?;
        ensure!(
            b.len() == SECRET_KEY_LEN,
            "not a minisign secret key (length {})",
            b.len()
        );
        ensure!(&b[0..2] == SIG_ALG, "unsupported signature algorithm");
        ensure!(
            b[2..4] == [0, 0],
            "encrypted minisign secret keys are not supported; generate with `sp-plugin keygen` or `minisign -G -W`"
        );
        ensure!(&b[4..6] == CHK_ALG, "unsupported checksum algorithm");
        let key_id: [u8; 8] = b[54..62].try_into().unwrap();
        let sk64: [u8; 64] = b[62..126].try_into().unwrap();
        let chk: [u8; 32] = b[126..158].try_into().unwrap();
        // minisign 2 (and aead.dev/minisign) leave the checksum of unencrypted
        // Ed25519 keys all-zero; the seed/public-key match below still catches
        // corruption of the key itself.
        ensure!(
            chk == [0u8; 32] || checksum(&key_id, &sk64) == chk,
            "secret key checksum mismatch (corrupted key)"
        );
        let signing = SigningKey::from_keypair_bytes(&sk64)
            .map_err(|_| anyhow!("secret key and embedded public key do not match"))?;
        Ok(Self { key_id, signing })
    }

    /// Sign `data` (pre-hashed `ED` mode) with a trusted comment.
    pub fn sign(
        &self,
        data: &[u8],
        trusted_comment: &str,
        untrusted_comment: &str,
    ) -> Result<Signature> {
        ensure!(
            !trusted_comment.contains(['\n', '\r']) && !untrusted_comment.contains(['\n', '\r']),
            "comments must be single lines"
        );
        let digest = Blake2b512::digest(data);
        let signature = self.signing.sign(&digest).to_bytes();
        let mut global = Vec::with_capacity(64 + trusted_comment.len());
        global.extend_from_slice(&signature);
        global.extend_from_slice(trusted_comment.as_bytes());
        let global_signature = self.signing.sign(&global).to_bytes();
        Ok(Signature {
            untrusted_comment: untrusted_comment.to_string(),
            prehashed: true,
            key_id: self.key_id,
            signature,
            trusted_comment: trusted_comment.to_string(),
            global_signature,
        })
    }
}

impl PublicKey {
    pub fn to_minisign(&self) -> String {
        format!(
            "untrusted comment: minisign public key {}\n{}\n",
            key_id_hex(&self.key_id),
            self.to_base64()
        )
    }

    /// The bare base64 line (`RW…`), as passed to `minisign -P`.
    pub fn to_base64(&self) -> String {
        let mut b = Vec::with_capacity(42);
        b.extend_from_slice(SIG_ALG);
        b.extend_from_slice(&self.key_id);
        b.extend_from_slice(self.verifying.as_bytes());
        B64.encode(&b)
    }

    /// Accepts a minisign public key file or just its base64 line.
    pub fn from_minisign(text: &str) -> Result<Self> {
        let (_, payload) = comment_and_payload(text)?;
        let b = B64
            .decode(payload.as_bytes())
            .context("public key is not base64")?;
        ensure!(
            b.len() == 42,
            "not a minisign public key (length {})",
            b.len()
        );
        ensure!(&b[0..2] == SIG_ALG, "unsupported public key algorithm");
        let key_id: [u8; 8] = b[2..10].try_into().unwrap();
        let pk: [u8; 32] = b[10..42].try_into().unwrap();
        let verifying =
            VerifyingKey::from_bytes(&pk).map_err(|_| anyhow!("invalid ed25519 public key"))?;
        ensure!(!verifying.is_weak(), "weak ed25519 public key");
        Ok(Self { key_id, verifying })
    }

    /// Verify a signature over `data`: key id, file signature, then the global
    /// signature over the trusted comment.
    pub fn verify(&self, data: &[u8], sig: &Signature) -> Result<()> {
        ensure!(
            sig.key_id == self.key_id,
            "signature key id {} does not match public key {}",
            key_id_hex(&sig.key_id),
            key_id_hex(&self.key_id)
        );
        let s = ed25519_dalek::Signature::from_bytes(&sig.signature);
        let r = if sig.prehashed {
            self.verifying.verify_strict(&Blake2b512::digest(data), &s)
        } else {
            self.verifying.verify_strict(data, &s)
        };
        r.map_err(|_| {
            anyhow!("signature verification failed: the file was modified or signed by another key")
        })?;
        let mut global = Vec::with_capacity(64 + sig.trusted_comment.len());
        global.extend_from_slice(&sig.signature);
        global.extend_from_slice(sig.trusted_comment.as_bytes());
        self.verifying
            .verify_strict(
                &global,
                &ed25519_dalek::Signature::from_bytes(&sig.global_signature),
            )
            .map_err(|_| anyhow!("trusted comment signature verification failed"))?;
        Ok(())
    }
}

impl Signature {
    pub fn to_minisign(&self) -> String {
        let mut b = Vec::with_capacity(74);
        b.extend_from_slice(if self.prehashed {
            SIG_ALG_PREHASHED
        } else {
            SIG_ALG
        });
        b.extend_from_slice(&self.key_id);
        b.extend_from_slice(&self.signature);
        format!(
            "untrusted comment: {}\n{}\ntrusted comment: {}\n{}\n",
            self.untrusted_comment,
            B64.encode(&b),
            self.trusted_comment,
            B64.encode(self.global_signature)
        )
    }

    pub fn from_minisign(text: &str) -> Result<Self> {
        let lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).collect();
        ensure!(lines.len() >= 4, "a .minisig file has four lines");
        let untrusted_comment = lines[0]
            .strip_prefix("untrusted comment: ")
            .ok_or_else(|| anyhow!("line 1: expected `untrusted comment:`"))?
            .to_string();
        let b = B64.decode(lines[1].trim()).context("line 2: not base64")?;
        ensure!(b.len() == 74, "line 2: wrong signature length");
        let prehashed = match &b[0..2] {
            x if x == SIG_ALG_PREHASHED => true,
            x if x == SIG_ALG => false,
            _ => bail!("unsupported signature algorithm"),
        };
        let trusted_comment = lines[2]
            .strip_prefix("trusted comment: ")
            .ok_or_else(|| anyhow!("line 3: expected `trusted comment:`"))?
            .to_string();
        let g = B64.decode(lines[3].trim()).context("line 4: not base64")?;
        ensure!(g.len() == 64, "line 4: wrong global signature length");
        ensure!(
            lines[4..].iter().all(|l| l.trim().is_empty()),
            "trailing data after the signature"
        );
        Ok(Self {
            untrusted_comment,
            prehashed,
            key_id: b[2..10].try_into().unwrap(),
            signature: b[10..74].try_into().unwrap(),
            trusted_comment,
            global_signature: g.try_into().unwrap(),
        })
    }

    /// `key:value` fields of the trusted comment (tab separated).
    pub fn trusted_fields(&self) -> BTreeMap<String, String> {
        parse_trusted(&self.trusted_comment)
    }
}

pub fn parse_trusted(tc: &str) -> BTreeMap<String, String> {
    tc.split('\t')
        .filter_map(|f| f.split_once(':'))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Build a trusted comment from fields, refusing separators inside values.
pub fn trusted_comment(fields: &[(&str, &str)]) -> Result<String> {
    let mut parts = Vec::new();
    for (k, v) in fields {
        ensure!(
            !v.contains(['\t', '\n', '\r']) && !k.contains([':', '\t']),
            "trusted comment field {k} contains a separator"
        );
        parts.push(format!("{k}:{v}"));
    }
    Ok(parts.join("\t"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_files_round_trip() {
        let sk = SecretKey::generate().unwrap();
        let sk2 = SecretKey::from_minisign(&sk.to_minisign().unwrap()).unwrap();
        assert_eq!(sk.public(), sk2.public());
        let pk = PublicKey::from_minisign(&sk.public().to_minisign()).unwrap();
        assert_eq!(pk, sk.public());
        let bare = PublicKey::from_minisign(&sk.public().to_base64()).unwrap();
        assert_eq!(bare, pk);
    }

    #[test]
    fn signature_round_trip_and_tamper() {
        let sk = SecretKey::generate().unwrap();
        let pk = sk.public();
        let sig = sk
            .sign(b"hello", "timestamp:0\tfile:x", "signature")
            .unwrap();
        let parsed = Signature::from_minisign(&sig.to_minisign()).unwrap();
        assert_eq!(parsed, sig);
        pk.verify(b"hello", &parsed).unwrap();
        assert!(pk.verify(b"hellO", &parsed).is_err());
        let mut tc = parsed.clone();
        tc.trusted_comment.push('x');
        assert!(pk.verify(b"hello", &tc).is_err());
        let other = SecretKey::generate().unwrap().public();
        assert!(other.verify(b"hello", &parsed).is_err());
    }

    #[test]
    fn corrupted_secret_key_is_refused() {
        let sk = SecretKey::generate().unwrap();
        let text = sk.to_minisign().unwrap();
        let mut lines: Vec<String> = text.lines().map(String::from).collect();
        let mut raw = B64.decode(&lines[1]).unwrap();
        raw[70] ^= 1;
        lines[1] = B64.encode(raw);
        assert!(SecretKey::from_minisign(&lines.join("\n")).is_err());
    }
}
