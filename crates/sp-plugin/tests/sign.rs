//! Signing and verification: library round trip, CLI round trip, tampering.

mod common;

use sp_plugin::sign::{SecretKey, Signature};
use sp_plugin::spx::{self, PackOptions};

#[test]
fn library_round_trip_and_tamper() {
    let sk = SecretKey::generate().unwrap();
    let pk = sk.public();
    let data = b"index contents".to_vec();
    let sig = sk
        .sign(&data, "timestamp:0\tfile:index.json", "test")
        .unwrap();
    let text = sig.to_minisign();
    let parsed = Signature::from_minisign(&text).unwrap();
    pk.verify(&data, &parsed).unwrap();

    let mut d2 = data.clone();
    d2[0] ^= 1;
    assert!(pk.verify(&d2, &parsed).is_err());

    // Editing the trusted comment breaks the global signature.
    let forged = text.replace("file:index.json", "file:evil.json");
    let forged = Signature::from_minisign(&forged).unwrap();
    assert!(pk.verify(&data, &forged).is_err());

    // Another key.
    assert!(SecretKey::generate()
        .unwrap()
        .public()
        .verify(&data, &parsed)
        .is_err());
}

fn setup() -> (
    tempfile::TempDir,
    std::path::PathBuf,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let t = tempfile::tempdir().unwrap();
    let dir = common::plugin_dir(&t.path().join("src"), common::MANIFEST);
    let (_, bytes) = spx::pack(&dir, &PackOptions::default()).unwrap();
    let pkg = t.path().join("acme.heatmap-1.0.0.spx");
    std::fs::write(&pkg, bytes).unwrap();
    let key = t.path().join("market");
    let o = common::run(&["keygen", "-o", key.to_str().unwrap()]);
    assert_eq!(common::code(&o), 0, "{}", common::stderr(&o));
    (t, pkg, key.with_extension("key"), key.with_extension("pub"))
}

#[test]
fn cli_round_trip() {
    let (_t, pkg, key, pubk) = setup();
    let o = common::run(&[
        "sign",
        pkg.to_str().unwrap(),
        "--key",
        key.to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 0, "{}", common::stderr(&o));
    let sig = std::fs::read_to_string(format!("{}.minisig", pkg.display())).unwrap();
    assert!(sig.contains("\tid:acme.heatmap\tversion:1.0.0"));
    let o = common::run(&[
        "verify",
        pkg.to_str().unwrap(),
        "--pubkey",
        pubk.to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 0, "{}", common::stderr(&o));
    assert!(common::stdout(&o).contains("package acme.heatmap 1.0.0"));

    // The bare base64 public key works too.
    let b64 = std::fs::read_to_string(&pubk)
        .unwrap()
        .lines()
        .nth(1)
        .unwrap()
        .to_string();
    let o = common::run(&["verify", pkg.to_str().unwrap(), "--pubkey", &b64]);
    assert_eq!(common::code(&o), 0);

    // The secret key file is private.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&key).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    // keygen refuses to overwrite.
    let o = common::run(&["keygen", "-o", key.with_extension("").to_str().unwrap()]);
    assert_eq!(common::code(&o), 1);
}

#[test]
fn key_from_environment() {
    let (_t, pkg, key, pubk) = setup();
    let o = common::bin()
        .args(["sign", pkg.to_str().unwrap(), "--key-env", "SP_TEST_KEY"])
        .env("SP_TEST_KEY", std::fs::read_to_string(&key).unwrap())
        .output()
        .unwrap();
    assert_eq!(common::code(&o), 0, "{}", common::stderr(&o));
    let o = common::run(&[
        "verify",
        pkg.to_str().unwrap(),
        "--pubkey",
        pubk.to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 0);
}

#[test]
fn cli_detects_tampering() {
    let (t, pkg, key, pubk) = setup();
    assert_eq!(
        common::code(&common::run(&[
            "sign",
            pkg.to_str().unwrap(),
            "--key",
            key.to_str().unwrap()
        ])),
        0
    );
    let sig = format!("{}.minisig", pkg.display());

    // 1. A modified package (re-packed with a different wasm, valid MANIFEST).
    let mut files = spx::read_zip(&std::fs::read(&pkg).unwrap()).unwrap();
    files.insert("plugin.wasm".into(), wat::parse_str("(component)").unwrap());
    std::fs::write(&pkg, spx::pack_files(files).unwrap()).unwrap();
    let o = common::run(&[
        "verify",
        pkg.to_str().unwrap(),
        "--pubkey",
        pubk.to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 1);
    assert!(common::stderr(&o).contains("signature verification failed"));

    // 2. A signature by another key.
    let (_t2, pkg2, key2, _) = setup();
    assert_eq!(
        common::code(&common::run(&[
            "sign",
            pkg2.to_str().unwrap(),
            "--key",
            key2.to_str().unwrap()
        ])),
        0
    );
    let o = common::run(&[
        "verify",
        pkg2.to_str().unwrap(),
        "--pubkey",
        pubk.to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 1);
    assert!(common::stderr(&o).contains("key id"));

    // 3. A valid signature of another package presented for this one.
    let other_dir = common::plugin_dir(
        &t.path().join("other"),
        &common::MANIFEST.replace("version = \"1.0.0\"", "version = \"1.0.1\""),
    );
    let (_, other) = spx::pack(&other_dir, &PackOptions::default()).unwrap();
    let other_pkg = t.path().join("acme.heatmap-1.0.1.spx");
    std::fs::write(&other_pkg, other).unwrap();
    assert_eq!(
        common::code(&common::run(&[
            "sign",
            other_pkg.to_str().unwrap(),
            "--key",
            key.to_str().unwrap()
        ])),
        0
    );
    std::fs::copy(format!("{}.minisig", other_pkg.display()), &sig).unwrap();
    let o = common::run(&[
        "verify",
        pkg.to_str().unwrap(),
        "--pubkey",
        pubk.to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 1);

    // 4. A garbled signature file.
    std::fs::write(&sig, "untrusted comment: x\nnot base64\n").unwrap();
    let o = common::run(&[
        "verify",
        pkg.to_str().unwrap(),
        "--pubkey",
        pubk.to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 1);
}
