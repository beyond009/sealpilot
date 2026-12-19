//! Verifying signed files and packages: the one pipeline shared by
//! `sp-plugin verify`, the marketplace workflows and the SealPilot installer,
//! so what CI accepts and what the app installs cannot drift apart.
//!
//! [`verify_package`] checks, in this order, and refuses on the first failure:
//!
//! 1. the size cap ([`crate::spx::MAX_SPX_BYTES`]);
//! 2. the detached minisign signature, by a key in the caller's keyring, over
//!    the exact bytes, and its trusted comment (`sha256`, `id`, `version`) —
//!    before any byte of the archive is parsed;
//! 3. the canonical ZIP form and `MANIFEST.sha256` ([`crate::spx::open_bytes`]);
//! 4. that the signed id and version are the package's, and that the package is
//!    the one the caller expected (an index entry's sha256, id and version);
//! 5. the revocation list;
//! 6. every `sp-plugin lint` check on the packed files, with the marketplace
//!    profile (the official profile only for reserved ids signed with an
//!    official key);
//! 7. the component: the import allowlist of its world, the size cap
//!    ([`crate::spx::MAX_WASM_BYTES`]) and the manifest's world (with the
//!    `inspect` feature; without it the check fails closed).

use crate::diag::{Diagnostic, Severity};
use crate::index::{Index, Revoked, INDEX_SCHEMA};
use crate::manifest::{self, Kind, Profile};
use crate::sign::{self, PublicKey, Signature};
use crate::spx::{self, Spx};
use serde::Serialize;
use std::fmt;

/// A public key the verifier accepts signatures from.
#[derive(Debug, Clone)]
pub struct TrustedKey {
    /// Shown to the owner, e.g. "SealPilot marketplace".
    pub name: String,
    pub key: PublicKey,
    /// The official marketplace key (compiled into the app), as opposed to a
    /// key the owner chose to trust.
    pub official: bool,
}

impl TrustedKey {
    pub fn key_id(&self) -> String {
        sign::key_id_hex(&self.key.key_id)
    }
}

/// A signature that verified.
#[derive(Debug, Clone, Serialize)]
pub struct SignedBy {
    pub key_id: String,
    pub signer: String,
    pub official: bool,
    pub trusted_comment: String,
}

/// What the caller expects the package to be (from an index entry).
#[derive(Debug, Clone, Default)]
pub struct Expect {
    pub sha256: Option<String>,
    pub id: Option<String>,
    pub version: Option<String>,
}

/// A package that passed every check.
#[derive(Debug, Clone)]
pub struct Verified {
    pub spx: Spx,
    pub signed_by: SignedBy,
    /// Lint and inspect warnings (never errors).
    pub warnings: Vec<Diagnostic>,
    /// The WIT world the component targets (with the `inspect` feature).
    pub world: Option<String>,
}

/// Why a package or signed file was refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "refused", rename_all = "snake_case")]
pub enum Refused {
    TooLarge {
        size: usize,
        limit: usize,
    },
    /// The `.minisig` cannot be parsed.
    BadSignatureFile {
        message: String,
    },
    /// No trusted key has this key id.
    UntrustedKey {
        key_id: String,
    },
    /// The signature does not verify: the file was changed, or signed by another key with the same id.
    BadSignature {
        message: String,
    },
    /// The archive is not a canonical `.spx`, or `MANIFEST.sha256` does not match.
    Format {
        message: String,
    },
    /// Signed id, version or sha256, or the expected ones, do not match the package.
    Mismatch {
        message: String,
    },
    Revoked {
        reason: String,
        revoked_at: String,
    },
    /// `sp-plugin lint` errors.
    Lint {
        diagnostics: Vec<Diagnostic>,
    },
    /// Import allowlist, world or size errors.
    Inspect {
        diagnostics: Vec<Diagnostic>,
    },
    /// Only WASM plugins are installed from packages.
    NotWasm,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let list = |d: &[Diagnostic]| {
            d.iter()
                .filter(|x| x.is_error())
                .map(|x| x.to_string())
                .collect::<Vec<_>>()
                .join("; ")
        };
        match self {
            Refused::TooLarge { size, limit } => {
                write!(f, "the package is {size} bytes; the limit is {limit}")
            }
            Refused::BadSignatureFile { message } => write!(f, "unreadable signature: {message}"),
            Refused::UntrustedKey { key_id } => {
                write!(f, "signed with key id {key_id}, which is not a trusted key")
            }
            Refused::BadSignature { message } => write!(f, "bad signature: {message}"),
            Refused::Format { message } => write!(f, "not a valid package: {message}"),
            Refused::Mismatch { message } => write!(f, "{message}"),
            Refused::Revoked { reason, revoked_at } => {
                write!(f, "revoked on {revoked_at}: {reason}")
            }
            Refused::Lint { diagnostics } => {
                write!(f, "manifest check failed: {}", list(diagnostics))
            }
            Refused::Inspect { diagnostics } => {
                write!(f, "component check failed: {}", list(diagnostics))
            }
            Refused::NotWasm => write!(f, "only WASM plugins can be installed from a package"),
        }
    }
}

impl std::error::Error for Refused {}

/// Verifies a detached signature over `data` with the keyring. When the
/// trusted comment carries `sha256:`, it must be the data's.
pub fn verify_signature(
    data: &[u8],
    sig_text: &str,
    keys: &[TrustedKey],
) -> Result<(Signature, SignedBy), Refused> {
    let sig = Signature::from_minisign(sig_text).map_err(|e| Refused::BadSignatureFile {
        message: format!("{e:#}"),
    })?;
    let key = keys
        .iter()
        .find(|k| k.key.key_id == sig.key_id)
        .ok_or_else(|| Refused::UntrustedKey {
            key_id: sign::key_id_hex(&sig.key_id),
        })?;
    key.key
        .verify(data, &sig)
        .map_err(|e| Refused::BadSignature {
            message: format!("{e:#}"),
        })?;
    if let Some(h) = sig.trusted_fields().get("sha256") {
        let have = spx::sha256_hex(data);
        if *h != have {
            return Err(Refused::Mismatch {
                message: format!("the signature is for sha256 {h}, the file is {have}"),
            });
        }
    }
    let by = SignedBy {
        key_id: key.key_id(),
        signer: key.name.clone(),
        official: key.official,
        trusted_comment: sig.trusted_comment.clone(),
    };
    Ok((sig, by))
}

/// The signed id and version of a package signature must be the package's.
pub fn check_package_comment(sig: &Signature, s: &Spx) -> Result<(), Refused> {
    let f = sig.trusted_fields();
    let mismatch = |message: String| Err(Refused::Mismatch { message });
    match (f.get("id"), f.get("version")) {
        (Some(id), Some(v)) => {
            if *id != s.manifest.id {
                return mismatch(format!(
                    "signed for id {id}, the package is {}",
                    s.manifest.id
                ));
            }
            if *v != s.manifest.version {
                return mismatch(format!(
                    "signed for version {v}, the package is {}",
                    s.manifest.version
                ));
            }
            Ok(())
        }
        _ => mismatch("the package signature has no id and version in its trusted comment".into()),
    }
}

fn errors(d: &[Diagnostic]) -> bool {
    d.iter().any(|x| x.severity == Severity::Error)
}

/// The full install check. See the module docs for the order.
pub fn verify_package(
    bytes: &[u8],
    sig_text: &str,
    keys: &[TrustedKey],
    revoked: Option<&Revoked>,
    expect: &Expect,
) -> Result<Verified, Refused> {
    if bytes.len() > spx::MAX_SPX_BYTES {
        return Err(Refused::TooLarge {
            size: bytes.len(),
            limit: spx::MAX_SPX_BYTES,
        });
    }
    let (sig, signed_by) = verify_signature(bytes, sig_text, keys)?;
    let s = spx::open_bytes(bytes).map_err(|e| Refused::Format {
        message: format!("{e:#}"),
    })?;
    check_package_comment(&sig, &s)?;
    let m = &s.manifest;
    let mismatch = |what: &str, want: &str, have: &str| {
        Err(Refused::Mismatch {
            message: format!("expected {what} {want}, the package has {have}"),
        })
    };
    if let Some(h) = &expect.sha256 {
        if !h.eq_ignore_ascii_case(&s.sha256) {
            return mismatch("sha256", h, &s.sha256);
        }
    }
    if let Some(id) = &expect.id {
        if *id != m.id {
            return mismatch("id", id, &m.id);
        }
    }
    if let Some(v) = &expect.version {
        if *v != m.version {
            return mismatch("version", v, &m.version);
        }
    }
    if m.kind != Kind::Wasm {
        return Err(Refused::NotWasm);
    }
    if let Some(r) = revoked.and_then(|r| r.find(&m.id, &m.version, &s.sha256)) {
        return Err(Refused::Revoked {
            reason: r.reason.clone(),
            revoked_at: r.revoked_at.clone(),
        });
    }
    let profile = Profile {
        official: signed_by.official && manifest::is_reserved(&m.id),
    };
    let lint = crate::lint::lint_files(&s.files, crate::lint::Origin::Package, profile);
    if errors(&lint) {
        return Err(Refused::Lint { diagnostics: lint });
    }
    let mut warnings = lint;
    let world = inspect_component(&s, &mut warnings)?;
    Ok(Verified {
        spx: s,
        signed_by,
        warnings,
        world,
    })
}

#[cfg(feature = "inspect")]
fn inspect_component(s: &Spx, warnings: &mut Vec<Diagnostic>) -> Result<Option<String>, Refused> {
    let wasm = s
        .files
        .get(spx::PLUGIN_WASM)
        .ok_or_else(|| Refused::Format {
            message: "plugin.wasm is missing".into(),
        })?;
    let r = crate::inspect::inspect(wasm, Some(&s.manifest), spx::MAX_WASM_BYTES);
    if errors(&r.diagnostics) || !r.component {
        return Err(Refused::Inspect {
            diagnostics: r.diagnostics,
        });
    }
    warnings.extend(r.diagnostics);
    Ok(r.world)
}

#[cfg(not(feature = "inspect"))]
fn inspect_component(_: &Spx, _: &mut Vec<Diagnostic>) -> Result<Option<String>, Refused> {
    Err(Refused::Inspect {
        diagnostics: vec![Diagnostic::error(
            "wasm/backend",
            "this build cannot inspect components (sp-plugin without the `inspect` feature)",
        )],
    })
}

/// Verifies a signed `index.json` and parses it.
pub fn verify_index(
    bytes: &[u8],
    sig_text: &str,
    keys: &[TrustedKey],
) -> Result<(Index, SignedBy), Refused> {
    let (_, by) = verify_signature(bytes, sig_text, keys)?;
    let text = std::str::from_utf8(bytes).map_err(|_| Refused::Format {
        message: "index.json is not UTF-8".into(),
    })?;
    let idx: Index = serde_json::from_str(text).map_err(|e| Refused::Format {
        message: format!("index.json: {e}"),
    })?;
    if idx.schema != INDEX_SCHEMA {
        return Err(Refused::Format {
            message: format!("index.json schema {} is not supported", idx.schema),
        });
    }
    Ok((idx, by))
}

/// Verifies a signed `revoked.json` and parses it.
pub fn verify_revoked(
    bytes: &[u8],
    sig_text: &str,
    keys: &[TrustedKey],
) -> Result<(Revoked, SignedBy), Refused> {
    let (_, by) = verify_signature(bytes, sig_text, keys)?;
    let text = std::str::from_utf8(bytes).map_err(|_| Refused::Format {
        message: "revoked.json is not UTF-8".into(),
    })?;
    let r = Revoked::parse(text).map_err(|e| Refused::Format {
        message: format!("{e:#}"),
    })?;
    Ok((r, by))
}
