//! The vault: plugins hold [`SecretRef`] handles; the kernel signs with the secret, which the plugin never sees.

use std::fmt;

use async_trait::async_trait;
use ed25519_dalek::{Signer, SigningKey};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Sha256, Sha512};
use zeroize::Zeroize;

use crate::ctx::Ctx;
use crate::error::{KernelError, Result};
use crate::permissions::Permission;
use crate::secret_use::HeldSecret;

/// A handle on a secret: `<scope>/<path>`, such as `exchange/7/secret` or `llm/openai`.
///
/// The scope decides which permission uses it: `exchange/…` needs `secrets:sign:exchange`, `llm/…` needs
/// `secrets:llm`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SecretRef(String);

impl SecretRef {
    pub fn new(path: impl Into<String>) -> SecretRef {
        SecretRef(path.into())
    }

    /// An exchange account's secret field, e.g. `SecretRef::exchange(7, "secret")`.
    pub fn exchange(account: i64, field: &str) -> SecretRef {
        SecretRef(format!("exchange/{account}/{field}"))
    }

    /// A model provider's API key.
    pub fn llm(provider: &str) -> SecretRef {
        SecretRef(format!("llm/{provider}"))
    }

    pub fn path(&self) -> &str {
        &self.0
    }

    pub fn scope(&self) -> &str {
        self.0.split('/').next().unwrap_or("")
    }

    /// The permission that uses this secret, if any may.
    pub fn permission(&self) -> Option<Permission> {
        match self.scope() {
            "exchange" => Some(Permission::SignExchange),
            "llm" => Some(Permission::SecretsLlm),
            _ => None,
        }
    }
}

impl fmt::Display for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Secret bytes, wiped on drop and never printed.
pub struct SecretBytes(Vec<u8>);

impl SecretBytes {
    pub fn new(bytes: Vec<u8>) -> SecretBytes {
        SecretBytes(bytes)
    }
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for SecretBytes {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretBytes([redacted; {}])", self.0.len())
    }
}

/// Where secrets live. The app supplies the real store (its encrypted account keys).
#[async_trait]
pub trait SecretBackend: Send + Sync + 'static {
    /// The secret behind a handle.
    async fn load(&self, r: &SecretRef) -> Result<SecretBytes>;

    /// Signs EIP-712 typed data with the key behind `r`, returning the 65-byte `r‖s‖v` signature. Backends
    /// that hold Ethereum keys implement it.
    async fn sign_eip712(&self, r: &SecretRef, typed_data: &serde_json::Value) -> Result<Vec<u8>> {
        let _ = (r, typed_data);
        Err(KernelError::Unavailable(
            "EIP-712 signing is not supported by this secret backend".into(),
        )
        .into())
    }

    /// Stores a secret the kernel created (the Web Push key). If one is already stored, the stored one is kept.
    /// Backends that hold such secrets implement it; see [`crate::SealedRows`].
    async fn store(&self, r: &SecretRef, secret: SecretBytes) -> Result<()> {
        let _ = secret;
        Err(KernelError::Unavailable(format!("this secret backend cannot store {r}")).into())
    }
}

/// A backend with no secrets.
pub struct NoSecrets;

#[async_trait]
impl SecretBackend for NoSecrets {
    async fn load(&self, r: &SecretRef) -> Result<SecretBytes> {
        Err(KernelError::Unavailable(format!("no secret {r}")).into())
    }
}

/// HMAC-SHA256 of `msg` keyed by `key`.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut mac =
        <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(msg);
    mac.finalize().into_bytes().into()
}

/// HMAC-SHA512 of `msg` keyed by `key` (Gate.io signs with it).
pub fn hmac_sha512(key: &[u8], msg: &[u8]) -> [u8; 64] {
    let mut mac =
        <Hmac<Sha512> as KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(msg);
    mac.finalize().into_bytes().into()
}

/// HMAC-SHA512 keyed by the base64-decoded secret (Kraken hands out its secrets base64-encoded).
pub fn hmac_sha512_b64key(secret_b64: &[u8], msg: &[u8]) -> Result<[u8; 64]> {
    use base64::Engine as _;
    let text: Vec<u8> = secret_b64
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    let key = zeroize::Zeroizing::new(
        base64::engine::general_purpose::STANDARD
            .decode(&text)
            .map_err(|_| KernelError::Unavailable("the secret is not base64".into()))?,
    );
    Ok(hmac_sha512(&key, msg))
}

/// The P-256 key of an ES256 secret: PEM (`EC PRIVATE KEY`, as Coinbase gives it, or PKCS#8 `PRIVATE KEY`) with
/// real newlines, `\n` escapes (a JSON key file pasted whole) or none at all (a one-line input drops them), or
/// the bare base64 DER.
fn p256_key(secret: &SecretBytes) -> Result<p256::ecdsa::SigningKey> {
    use base64::Engine as _;
    use p256::pkcs8::DecodePrivateKey;
    let bad = || -> anyhow::Error {
        KernelError::Unavailable("the secret is not an ECDSA P-256 private key".into()).into()
    };
    let text = zeroize::Zeroizing::new(
        std::str::from_utf8(secret.expose())
            .map_err(|_| bad())?
            .replace("\\n", "\n"),
    );
    let body = match (text.find("-----BEGIN"), text.rfind("-----END")) {
        (Some(b), Some(e)) if e > b => {
            let block = &text[b + 10..e];
            match block.find("-----") {
                Some(i) => &block[i + 5..],
                None => return Err(bad()),
            }
        }
        _ => text.as_str(),
    };
    let b64 = zeroize::Zeroizing::new(
        body.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>(),
    );
    let der = zeroize::Zeroizing::new(
        base64::engine::general_purpose::STANDARD
            .decode(b64.as_bytes())
            .map_err(|_| bad())?,
    );
    let key = p256::SecretKey::from_sec1_der(&der)
        .or_else(|_| p256::SecretKey::from_pkcs8_der(&der))
        .map_err(|_| bad())?;
    Ok(p256::ecdsa::SigningKey::from(&key))
}

/// ES256: ECDSA over P-256 of SHA-256(`msg`), deterministic nonce (RFC 6979), as the 64-byte `r‖s` a JWS carries.
pub fn sign_es256(secret: &SecretBytes, msg: &[u8]) -> Result<[u8; 64]> {
    use p256::ecdsa::signature::Signer;
    let key = p256_key(secret)?;
    let sig: p256::ecdsa::Signature = key.sign(msg);
    let mut out = [0u8; 64];
    out.copy_from_slice(&sig.to_bytes());
    Ok(out)
}

fn ed25519_key(secret: &SecretBytes) -> Result<SigningKey> {
    let b = secret.expose();
    // A 32-byte seed, or a 64-byte keypair (seed then public key).
    let seed: [u8; 32] = match b.len() {
        32 | 64 => b[..32].try_into().expect("length checked"),
        n => {
            return Err(KernelError::Unavailable(format!(
                "an Ed25519 secret is 32 or 64 bytes, not {n}"
            ))
            .into())
        }
    };
    Ok(SigningKey::from_bytes(&seed))
}

/// A plugin's vault handle. Every call checks the secret's permission and is audited.
#[derive(Clone)]
pub struct VaultHandle {
    ctx: Ctx,
}

impl VaultHandle {
    pub(crate) fn new(ctx: Ctx) -> VaultHandle {
        VaultHandle { ctx }
    }

    async fn load_for_signing(&self, r: &SecretRef) -> Result<SecretBytes> {
        // Signing is for exchange keys only; LLM keys are attached by the egress client, never used to sign.
        if r.permission() != Some(Permission::SignExchange) {
            return Err(self.ctx.deny(format!("secrets:sign:{}", r.scope())));
        }
        self.ctx.require(&Permission::SignExchange)?;
        let k = self.ctx.kernel()?;
        let s = k.secrets.load(r).await?;
        self.ctx.allow("secrets:sign:exchange");
        Ok(s)
    }

    pub async fn sign_hmac_sha256(&self, r: &SecretRef, msg: &[u8]) -> Result<[u8; 32]> {
        let s = self.load_for_signing(r).await?;
        Ok(hmac_sha256(s.expose(), msg))
    }

    pub async fn sign_hmac_sha512(&self, r: &SecretRef, msg: &[u8]) -> Result<[u8; 64]> {
        let s = self.load_for_signing(r).await?;
        Ok(hmac_sha512(s.expose(), msg))
    }

    /// The public API key of an exchange account (`exchange/<account>/key`): exchanges want it beside each
    /// signature. Needs `secrets:sign:exchange`. Only the `key` field is returned this way; secrets and
    /// passphrases never leave the vault.
    pub async fn exchange_key(&self, account: i64) -> Result<String> {
        self.public_key_field(account, "key").await
    }

    /// The public part of an account's second key (`exchange/<account>/ws_key`: Kraken's WebSocket key, whose
    /// secret is `ws_secret`). Same permission and rules as [`Self::exchange_key`].
    pub async fn exchange_ws_key(&self, account: i64) -> Result<String> {
        self.public_key_field(account, "ws_key").await
    }

    async fn public_key_field(&self, account: i64, field: &str) -> Result<String> {
        let s = self
            .load_for_signing(&SecretRef::exchange(account, field))
            .await?;
        Ok(String::from_utf8(s.expose().to_vec())
            .map_err(|_| KernelError::Unavailable("the API key is not text".into()))?
            .trim()
            .to_string())
    }

    /// HMAC-SHA512 keyed by the base64-decoded secret behind `r` (Kraken Futures: REST `Authent` and the
    /// WebSocket challenge).
    pub async fn sign_hmac_sha512_b64key(&self, r: &SecretRef, msg: &[u8]) -> Result<[u8; 64]> {
        let s = self.load_for_signing(r).await?;
        hmac_sha512_b64key(s.expose(), msg)
    }

    /// ES256 (ECDSA P-256 with SHA-256) with the PEM private key behind `r`: the 64-byte `r‖s` of a JWT (Coinbase
    /// CDP keys). The key never leaves the vault.
    pub async fn sign_es256(&self, r: &SecretRef, msg: &[u8]) -> Result<[u8; 64]> {
        let s = self.load_for_signing(r).await?;
        sign_es256(&s, msg)
    }

    /// The SEC1 uncompressed public key (65 bytes) behind an ES256 secret (needs the same permission as signing).
    pub async fn es256_public_key(&self, r: &SecretRef) -> Result<Vec<u8>> {
        let s = self.load_for_signing(r).await?;
        Ok(p256_key(&s)?
            .verifying_key()
            .to_sec1_point(false)
            .as_bytes()
            .to_vec())
    }

    pub async fn sign_ed25519(&self, r: &SecretRef, msg: &[u8]) -> Result<[u8; 64]> {
        let s = self.load_for_signing(r).await?;
        Ok(ed25519_key(&s)?.sign(msg).to_bytes())
    }

    /// The Ed25519 public key behind `r` (needs the same permission as signing).
    pub async fn ed25519_public_key(&self, r: &SecretRef) -> Result<[u8; 32]> {
        let s = self.load_for_signing(r).await?;
        Ok(ed25519_key(&s)?.verifying_key().to_bytes())
    }

    /// EIP-712 signing, done by the secret backend.
    pub async fn sign_eip712(
        &self,
        r: &SecretRef,
        typed_data: &serde_json::Value,
    ) -> Result<Vec<u8>> {
        if r.permission() != Some(Permission::SignExchange) {
            return Err(self.ctx.deny(format!("secrets:sign:{}", r.scope())));
        }
        self.ctx.require(&Permission::SignExchange)?;
        let k = self.ctx.kernel()?;
        let sig = k.secrets.sign_eip712(r, typed_data).await?;
        self.ctx.allow("secrets:sign:exchange");
        Ok(sig)
    }

    /// The scopes a fresh access token of an OAuth refresh-token grant carries (`refresh` is the refresh token).
    /// Asks the token endpoint for a new token (not the cached one, so a narrowed grant shows at once), reads
    /// its scopes (see [`crate::OAuth2Scopes`]) and drops it. Needs the secrets' permission; audited. Only scope
    /// names and the lifetime come back.
    pub async fn oauth2_scopes(
        &self,
        refresh: &SecretRef,
        grant: &crate::oauth::OAuth2Grant,
    ) -> Result<crate::oauth::OAuth2Scopes> {
        let l = crate::oauth::load(&self.ctx, refresh, grant).await?;
        let a = crate::oauth::request(&self.ctx, grant, &l, grant.scope.as_deref()).await?;
        let Some(token) = a.token.as_ref() else {
            return Err(KernelError::Unavailable(match &a.error {
                Some(e) => format!(
                    "the token endpoint refused the grant: HTTP {} {e}",
                    a.status
                ),
                None => format!("the token endpoint gave no access token: HTTP {}", a.status),
            })
            .into());
        };
        Ok(crate::oauth::OAuth2Scopes {
            scopes: crate::oauth::scopes_of(a.scope.as_deref(), Some(token)),
            expires_in: a.expires_in,
        })
    }

    /// Asks the token endpoint for an access token with exactly `scope` (RFC 6749 §6: a refresh may ask for a
    /// subset of the grant's scopes) and says whether the server gave one. A read-only check asks for a write
    /// scope and expects [`crate::ScopeProbe::Refused`]. The token, if any, is dropped unused and never cached.
    /// Needs the secrets' permission; audited.
    pub async fn oauth2_probe(
        &self,
        refresh: &SecretRef,
        grant: &crate::oauth::OAuth2Grant,
        scope: &str,
    ) -> Result<crate::oauth::ScopeProbe> {
        use crate::oauth::ScopeProbe;
        let l = crate::oauth::load(&self.ctx, refresh, grant).await?;
        let a = crate::oauth::request(&self.ctx, grant, &l, Some(scope)).await?;
        Ok(match (a.token, a.error) {
            (Some(t), _) => ScopeProbe::Granted {
                scopes: crate::oauth::scopes_of(a.scope.as_deref(), Some(&t)),
            },
            (None, Some(error)) if (400..500).contains(&a.status) => ScopeProbe::Refused { error },
            _ => ScopeProbe::Unclear { status: a.status },
        })
    }

    /// Hands a secret the plugin received (a token typed into a setup form) to the kernel. Attach it with
    /// [`HeldSecret::secret_ref`]; only this plugin can, and only until the guard is dropped.
    pub fn hold(&self, secret: impl Into<Vec<u8>>) -> HeldSecret {
        HeldSecret::new(self.ctx.id(), secret.into())
    }

    /// The public half of a Web Push (VAPID) key, base64url, creating and storing the key on first use. `r` is a
    /// secret this plugin may use (for `notify.webpush`, `adopted/settings/vapid`).
    pub async fn webpush_public_key(&self, r: &SecretRef) -> Result<String> {
        let k = self.ctx.kernel()?;
        let (secret, label) = match crate::secret_use::load_for(&self.ctx, r).await {
            Ok(s) => s,
            Err(e) if is_missing(&e) => {
                k.secrets.store(r, crate::webpush::generate()).await?;
                crate::secret_use::load_for(&self.ctx, r).await?
            }
            Err(e) => return Err(e),
        };
        self.ctx.allow(&label);
        crate::webpush::public_key(&secret)
    }
}

fn is_missing(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<KernelError>(),
        Some(KernelError::Unavailable(_))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc4231_case_2() {
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex::encode(mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn ed25519_matches_rfc8032_test_1() {
        let seed = hex::decode("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")
            .unwrap();
        let key = ed25519_key(&SecretBytes::new(seed)).unwrap();
        assert_eq!(
            hex::encode(key.verifying_key().to_bytes()),
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        let sig = key.sign(b"").to_bytes();
        assert_eq!(
            hex::encode(sig),
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        );
    }

    /// RFC 6979 A.2.5: the P-256 key, as SEC1 DER (`ECPrivateKey` with the curve, no public key).
    fn rfc6979_p256_der() -> Vec<u8> {
        let x = hex::decode("c9afa9d845ba75166b5c215767b1d6934e50c3db36e89b127b8a622b120f6721")
            .unwrap();
        let mut der = vec![0x30, 0x31, 0x02, 0x01, 0x01, 0x04, 0x20];
        der.extend(x);
        der.extend([
            0xa0, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07,
        ]);
        der
    }

    fn pem(der: &[u8], sep: &str) -> String {
        use base64::Engine as _;
        let b = base64::engine::general_purpose::STANDARD.encode(der);
        let lines: Vec<&str> = b
            .as_bytes()
            .chunks(64)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect();
        // The armour label is split so the repository's leak check does not take the test for a key.
        let label = concat!("EC PRIVATE", " KEY");
        format!(
            "-----BEGIN {label}-----{sep}{}{sep}-----END {label}-----{sep}",
            lines.join(sep)
        )
    }

    #[test]
    fn es256_matches_rfc6979_a25() {
        let der = rfc6979_p256_der();
        // As Coinbase shows it, as a JSON key file holds it (escaped), as a one-line input leaves it, bare base64.
        let forms = [pem(&der, "\n"), pem(&der, "\\n"), pem(&der, ""), {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode(&der)
        }];
        for f in forms {
            let s = SecretBytes::new(f.clone().into_bytes());
            let sig = sign_es256(&s, b"sample").unwrap();
            assert_eq!(
                hex::encode(sig),
                "efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716\
                 f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8",
                "{f}"
            );
            let sig = sign_es256(&s, b"test").unwrap();
            assert_eq!(
                hex::encode(sig),
                "f1abb023518351cd71d881567b1ea663ed3efcf6c5132b354f28d3b0b7d38367\
                 019f4113742a2b14bd25926b49c649155f267e60d3814b4c0cc84250e46f0083"
            );
        }
        let pk = p256_key(&SecretBytes::new(pem(&der, "\n").into_bytes()))
            .unwrap()
            .verifying_key()
            .to_sec1_point(false)
            .as_bytes()
            .to_vec();
        assert_eq!(
            hex::encode(pk),
            "0460fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb6\
             7903fe1008b8bc99a41ae9e95628bc64f2f1b20c2d7e9f5177a3c294d4462299"
        );
        assert!(sign_es256(&SecretBytes::new(b"not a key".to_vec()), b"x").is_err());
        assert!(sign_es256(
            &SecretBytes::new(
                concat!(
                    "-----BEGIN EC PRIVATE",
                    " KEY-----\nAAAA\n-----END EC PRIVATE",
                    " KEY-----"
                )
                .as_bytes()
                .to_vec()
            ),
            b"x"
        )
        .is_err());
    }

    #[test]
    fn kraken_challenge_matches_the_documented_example() {
        // docs.kraken.com, Derivatives WebSocket guide, "Sign challenge".
        use base64::Engine as _;
        use sha2::Digest;
        let secret = b"7zxMEF5p/Z8l2p2U7Ghv6x14Af+Fx+92tPgUdVQ748FOIrEoT9bgT+bTRfXc5pz8na+hL/QdrCVG7bh9KpT0eMTm";
        let digest = Sha256::digest(b"c100b894-1729-464d-ace1-52dbce11db42");
        let mac = hmac_sha512_b64key(secret, &digest).unwrap();
        assert_eq!(
            base64::engine::general_purpose::STANDARD.encode(mac),
            "4JEpF3ix66GA2B+ooK128Ift4XQVtc137N9yeg4Kqsn9PI0Kpzbysl9M1IeCEdjg0zl00wkVqcsnG4bmnlMb3A=="
        );
        assert!(hmac_sha512_b64key(b"not base64!", b"x").is_err());
    }

    #[test]
    fn refs_and_redaction() {
        assert_eq!(
            SecretRef::exchange(7, "secret").permission(),
            Some(Permission::SignExchange)
        );
        assert_eq!(
            SecretRef::llm("x").permission(),
            Some(Permission::SecretsLlm)
        );
        assert_eq!(SecretRef::new("wallet/1").permission(), None);
        assert_eq!(
            format!("{:?}", SecretBytes::new(vec![1, 2, 3])),
            "SecretBytes([redacted; 3])"
        );
    }
}
