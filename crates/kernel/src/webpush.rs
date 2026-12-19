//! Web Push (RFC 8030, 8291, 8292) done by the kernel, so the plugin holds neither the browser's subscription
//! (its endpoint is a capability URL, its keys decrypt the message) nor the server's VAPID private key.
//!
//! The plugin sends an [`crate::EgressRequest`] whose body is the plaintext payload, with
//! [`crate::SecretPlacement::WebPush`]: the kernel loads the subscription, encrypts the payload to the browser's
//! key, signs a VAPID token with the server key and posts to the endpoint, which must be a manifest host.

use std::time::Duration;

use web_push_native::jwt_simple::algorithms::ES256KeyPair;
use web_push_native::WebPushBuilder;

use crate::error::{KernelError, Result};
use crate::vault::SecretBytes;

/// The VAPID token lifetime (what `sealpilot-notify` uses).
pub(crate) const VAPID_VALID: Duration = Duration::from_secs(12 * 3600);

pub(crate) fn key_pair(secret: &SecretBytes) -> Result<ES256KeyPair> {
    ES256KeyPair::from_bytes(secret.expose())
        .map_err(|_| KernelError::Unavailable("the Web Push key is unreadable".into()).into())
}

/// A new VAPID key pair, as bytes for the secret store.
pub(crate) fn generate() -> SecretBytes {
    SecretBytes::new(ES256KeyPair::generate().to_bytes())
}

/// The public key in the form `pushManager.subscribe({applicationServerKey})` expects (base64url).
pub(crate) fn public_key(secret: &SecretBytes) -> Result<String> {
    use base64::Engine as _;
    use web_push_native::jwt_simple::prelude::ECDSAP256PublicKeyLike;
    let kp = key_pair(secret)?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(kp.public_key().public_key().to_bytes_uncompressed()))
}

/// A built push message: endpoint URL, headers, encrypted body.
pub(crate) type PushRequest = (String, Vec<(String, Vec<u8>)>, Vec<u8>);

/// The encrypted, VAPID-signed request for one message: (endpoint URL, headers, body).
pub(crate) fn build(
    subscription: &SecretBytes,
    vapid: &SecretBytes,
    contact: &str,
    payload: &[u8],
) -> Result<PushRequest> {
    let builder: WebPushBuilder = serde_json::from_slice(subscription.expose())
        .map_err(|_| KernelError::Unavailable("the push subscription is unreadable".into()))?;
    let kp = key_pair(vapid)?;
    let req = builder
        .with_valid_duration(VAPID_VALID)
        .with_vapid(&kp, contact)
        .build(payload.to_vec())
        .map_err(|e| KernelError::Unavailable(format!("push encryption: {e}")))?;
    let (parts, body) = req.into_parts();
    let headers = parts
        .headers
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.as_bytes().to_vec()))
        .collect();
    Ok((parts.uri.to_string(), headers, body))
}
