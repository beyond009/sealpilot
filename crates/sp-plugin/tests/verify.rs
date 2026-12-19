//! `verify::verify_package`, the pipeline the app's installer runs.

mod common;

use sp_plugin::index::{Revocation, Revoked};
use sp_plugin::sign::{self, SecretKey};
use sp_plugin::spx::{self, PackOptions};
use sp_plugin::verify::{verify_package, Expect, Refused, TrustedKey};

fn package(manifest: &str) -> Vec<u8> {
    let t = tempfile::tempdir().unwrap();
    let dir = common::plugin_dir(t.path(), manifest);
    spx::pack(&dir, &PackOptions::default()).unwrap().1
}

fn sign_pkg(sk: &SecretKey, bytes: &[u8]) -> String {
    let p = spx::open_bytes(bytes).unwrap();
    let sha = spx::sha256_hex(bytes);
    let tc = sign::trusted_comment(&[
        ("timestamp", "0"),
        ("file", &p.file_name()),
        ("sha256", &sha),
        ("id", &p.manifest.id),
        ("version", &p.manifest.version),
    ])
    .unwrap();
    sk.sign(bytes, &tc, "test").unwrap().to_minisign()
}

fn keyring(sk: &SecretKey) -> Vec<TrustedKey> {
    vec![TrustedKey {
        name: "test market".into(),
        key: sk.public(),
        official: true,
    }]
}

#[cfg(feature = "inspect")]
#[test]
fn a_signed_package_verifies() {
    let sk = SecretKey::generate().unwrap();
    let bytes = package(common::MANIFEST);
    let sig = sign_pkg(&sk, &bytes);
    let v = verify_package(&bytes, &sig, &keyring(&sk), None, &Expect::default()).unwrap();
    assert_eq!(v.spx.manifest.id, "acme.heatmap");
    assert!(v.signed_by.official);
    assert_eq!(v.world.as_deref(), Some("analyzer"));
    let want = Expect {
        sha256: Some(spx::sha256_hex(&bytes)),
        id: Some("acme.heatmap".into()),
        version: Some("1.0.0".into()),
    };
    verify_package(&bytes, &sig, &keyring(&sk), None, &want).unwrap();
    let wrong = Expect {
        version: Some("2.0.0".into()),
        ..want
    };
    assert!(matches!(
        verify_package(&bytes, &sig, &keyring(&sk), None, &wrong),
        Err(Refused::Mismatch { .. })
    ));
}

#[cfg(not(feature = "inspect"))]
#[test]
fn without_inspect_every_package_is_refused() {
    let sk = SecretKey::generate().unwrap();
    let bytes = package(common::MANIFEST);
    let sig = sign_pkg(&sk, &bytes);
    assert!(matches!(
        verify_package(&bytes, &sig, &keyring(&sk), None, &Expect::default()),
        Err(Refused::Inspect { .. })
    ));
}

#[test]
fn tampering_keys_and_revocation_are_refused() {
    let sk = SecretKey::generate().unwrap();
    let bytes = package(common::MANIFEST);
    let sig = sign_pkg(&sk, &bytes);
    let keys = keyring(&sk);

    let mut tampered = bytes.clone();
    let n = tampered.len();
    tampered[n / 2] ^= 1;
    assert!(matches!(
        verify_package(&tampered, &sig, &keys, None, &Expect::default()),
        Err(Refused::BadSignature { .. })
    ));

    let other = SecretKey::generate().unwrap();
    assert!(matches!(
        verify_package(
            &bytes,
            &sign_pkg(&other, &bytes),
            &keys,
            None,
            &Expect::default()
        ),
        Err(Refused::UntrustedKey { .. })
    ));
    assert!(matches!(
        verify_package(&bytes, "not a signature", &keys, None, &Expect::default()),
        Err(Refused::BadSignatureFile { .. })
    ));

    let mut r = Revoked::default();
    r.add(Revocation {
        id: "acme.heatmap".into(),
        versions: vec!["1.0.0".into()],
        sha256: vec![],
        reason: "exfiltrates notes".into(),
        revoked_at: "2026-12-19T00:00:00Z".into(),
    })
    .unwrap();
    match verify_package(&bytes, &sig, &keys, Some(&r), &Expect::default()) {
        Err(Refused::Revoked { reason, .. }) => assert_eq!(reason, "exfiltrates notes"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn lint_errors_are_refused_even_when_signed() {
    let sk = SecretKey::generate().unwrap();
    // A reserved prefix: only official plugins may use it.
    let bytes = package(
        &common::MANIFEST
            .replace("acme.heatmap", "ai.heatmap")
            .replace("p_acme_heatmap__", "p_ai_heatmap__"),
    );
    let sig = sign_pkg(&sk, &bytes);
    let mut keys = keyring(&sk);
    keys[0].official = false;
    match verify_package(&bytes, &sig, &keys, None, &Expect::default()) {
        Err(Refused::Lint { diagnostics }) => {
            assert!(diagnostics.iter().any(|d| d.is_error()), "{diagnostics:?}")
        }
        other => panic!("{other:?}"),
    }
}

#[cfg(feature = "inspect")]
#[test]
fn imports_outside_the_allowlist_are_refused() {
    let sk = SecretKey::generate().unwrap();
    let t = tempfile::tempdir().unwrap();
    let dir = common::plugin_dir(t.path(), common::MANIFEST);
    common::write(&dir, "plugin.wasm", common::fixture("hostile-wasi.wasm"));
    let bytes = spx::pack(&dir, &PackOptions::default()).unwrap().1;
    let sig = sign_pkg(&sk, &bytes);
    match verify_package(&bytes, &sig, &keyring(&sk), None, &Expect::default()) {
        Err(Refused::Inspect { diagnostics }) => {
            assert!(
                diagnostics.iter().any(|d| d.code.starts_with("wasm/")),
                "{diagnostics:?}"
            )
        }
        other => panic!("{other:?}"),
    }
}
