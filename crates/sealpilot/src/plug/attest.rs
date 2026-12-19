//! GitHub build-provenance attestations of marketplace packages (RFC 0001, section 12: "the installer verifies
//! the hash, signature and attestation").
//!
//! The marketplace release workflow runs `actions/attest` on every `.spx` and publishes the Sigstore bundle as
//! `<file>.sigstore.json`. For a public repository that bundle is signed through Sigstore's public-good instance:
//! a short-lived Fulcio certificate for the workflow identity, logged in Rekor.
//!
//! [`verify`] checks it offline with `sigstore-verify` against the trusted root embedded in that crate:
//!
//! - the certificate chain to Fulcio, its SCT, the Rekor inclusion proof and the signed timestamps;
//! - the DSSE signature, and that the in-toto statement's subject is the package's sha256;
//! - the issuer is GitHub Actions, and the identity is the marketplace repository's release workflow
//!   (`https://github.com/<repo>/.github/workflows/release.yml@<ref>`).
//!
//! The embedded trusted root is a snapshot. When Sigstore rotates a key it must be refreshed by updating
//! `sigstore-verify`; until then new bundles fail with a clear error and the owner can still install with the
//! signature alone only if no attestation repository is configured (see `install.rs`).

use serde::{Deserialize, Serialize};
use sigstore_verify::trust_root::{SigstoreInstance, TrustedRoot};
use sigstore_verify::types::{Bundle, Sha256Hash};
use sigstore_verify::{VerificationPolicy, Verifier};

/// GitHub Actions' OIDC issuer.
pub const ACTIONS_ISSUER: &str = "https://token.actions.githubusercontent.com";

/// What the installer found out about a package's attestation. Kept in `plugins.lock`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attestation {
    /// `verified`, `failed`, `unchecked` (a bundle exists but no repository is configured to check it against),
    /// or `none`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The workflow identity in the certificate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// Why it failed, or what was not checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Attestation {
    pub fn none() -> Attestation {
        Attestation {
            status: "none".into(),
            ..Attestation::default()
        }
    }

    pub fn unchecked(url: Option<String>, why: &str) -> Attestation {
        Attestation {
            status: "unchecked".into(),
            url,
            detail: Some(why.into()),
            ..Attestation::default()
        }
    }
}

/// `owner/name` of a GitHub repository.
pub fn valid_repo(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let ok = |s: Option<&str>| {
        s.is_some_and(|s| {
            !s.is_empty()
                && s.len() <= 100
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                && s != "."
                && s != ".."
        })
    };
    ok(parts.next()) && ok(parts.next()) && parts.next().is_none()
}

/// Verifies `bundle` (Sigstore bundle JSON) for a package with this sha256, built by `repo`'s release workflow.
pub fn verify(sha256_hex: &str, bundle: &[u8], repo: &str, url: Option<String>) -> Attestation {
    let fail = |detail: String| Attestation {
        status: "failed".into(),
        url: url.clone(),
        identity: None,
        detail: Some(detail),
    };
    if !valid_repo(repo) {
        return fail(format!("`{repo}` is not a GitHub repository (owner/name)"));
    }
    let bundle: Bundle = match std::str::from_utf8(bundle)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(t).map_err(|e| e.to_string()))
    {
        Ok(b) => b,
        Err(e) => return fail(format!("not a Sigstore bundle: {e}")),
    };
    let digest = match Sha256Hash::from_hex(sha256_hex) {
        Ok(d) => d,
        Err(e) => return fail(format!("bad sha256: {e}")),
    };
    let result = TrustedRoot::from_embedded(SigstoreInstance::PublicGood)
        .map_err(|e| e.to_string())
        .and_then(|root| Verifier::new(&root).map_err(|e| e.to_string()))
        .and_then(|v| {
            let policy = VerificationPolicy::any_identity().require_issuer(ACTIONS_ISSUER);
            v.verify(digest, &bundle, &policy)
                .map_err(|e| e.to_string())
        });
    let r = match result {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let identity = r.identity().map(|i| i.as_str().to_string());
    let want = format!("https://github.com/{repo}/.github/workflows/release.yml@");
    match &identity {
        Some(id) if id.starts_with(&want) && r.certificate_verified() && r.tlog_verified() => {
            Attestation {
                status: "verified".into(),
                url,
                identity,
                detail: None,
                msg_key: None,
                params: None,
            }
        }
        Some(id) => Attestation {
            identity: Some(id.clone()),
            ..fail(format!(
                "built by {id}, not by the release workflow of {repo}"
            ))
        },
        None => fail("the certificate names no identity".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real public-good attestation (astral-sh/uv 0.14.0, `actions/attest-build-provenance`) and one of its
    /// subjects, `uv-x86_64-unknown-linux-musl.tar.gz`.
    const BUNDLE: &[u8] = include_bytes!("testdata/uv-0.14.0.sigstore.json");
    const DIGEST: &str = "faea6f7a44be208b108a0356a889cad02491e558920276c8622cf8c9d2caca08";

    #[test]
    fn a_real_attestation_verifies_offline() {
        let a = verify(DIGEST, BUNDLE, "astral-sh/uv", None);
        assert_eq!(a.status, "verified", "{a:?}");
        assert!(a
            .identity
            .unwrap()
            .starts_with("https://github.com/astral-sh/uv/.github/workflows/release.yml@"));
    }

    #[test]
    fn wrong_digest_repo_or_bundle_fail() {
        let other = "0000000000000000000000000000000000000000000000000000000000000000";
        let a = verify(other, BUNDLE, "astral-sh/uv", None);
        assert_eq!(a.status, "failed");
        assert!(a.detail.unwrap().contains("subject"));
        let a = verify(DIGEST, BUNDLE, "evil/uv", None);
        assert_eq!(a.status, "failed");
        assert!(a.detail.unwrap().contains("not by the release workflow"));
        let mut tampered = BUNDLE.to_vec();
        let at = tampered.len() / 2;
        tampered[at] = if tampered[at] == b'A' { b'B' } else { b'A' };
        assert_eq!(
            verify(DIGEST, &tampered, "astral-sh/uv", None).status,
            "failed"
        );
        assert_eq!(verify(DIGEST, b"{}", "astral-sh/uv", None).status, "failed");
        assert_eq!(verify(DIGEST, BUNDLE, "not a repo", None).status, "failed");
    }
}
