//! The vault: plugins hold [`SecretRef`] handles; the kernel signs with the secret, which the plugin never sees.

use std::fmt;

use async_trait::async_trait;
use ed25519_dalek::{Signer, SigningKey};
use hmac::{Hmac, Mac};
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
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(msg);
    mac.finalize().into_bytes().into()
}

/// HMAC-SHA512 of `msg` keyed by `key` (Gate.io signs with it).
pub fn hmac_sha512(key: &[u8], msg: &[u8]) -> [u8; 64] {
    let mut mac = <Hmac<Sha512> as Mac>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(msg);
    mac.finalize().into_bytes().into()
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
        let s = self
            .load_for_signing(&SecretRef::exchange(account, "key"))
            .await?;
        Ok(String::from_utf8(s.expose().to_vec())
            .map_err(|_| KernelError::Unavailable("the API key is not text".into()))?
            .trim()
            .to_string())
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
