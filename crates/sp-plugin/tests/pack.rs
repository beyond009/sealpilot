//! `.spx` packing: determinism, contents, MANIFEST.sha256, canonical form.

mod common;

use sp_plugin::spx::{self, PackOptions};
use std::time::{Duration, SystemTime};

fn touch_all(dir: &std::path::Path, t: SystemTime) {
    for e in walkdir::WalkDir::new(dir) {
        let e = e.unwrap();
        if e.file_type().is_file() {
            let f = std::fs::File::options().write(true).open(e.path()).unwrap();
            f.set_modified(t).unwrap();
        }
    }
}

#[test]
fn packing_twice_gives_the_same_bytes() {
    let a = tempfile::tempdir().unwrap();
    let dir = common::plugin_dir(a.path(), common::MANIFEST);
    let (_, one) = spx::pack(&dir, &PackOptions::default()).unwrap();
    let (_, two) = spx::pack(&dir, &PackOptions::default()).unwrap();
    assert_eq!(one, two);

    // A copy elsewhere, with other mtimes, still gives identical bytes.
    let b = tempfile::tempdir().unwrap();
    let other = common::plugin_dir(&b.path().join("deeper/path"), common::MANIFEST);
    touch_all(
        &other,
        SystemTime::UNIX_EPOCH + Duration::from_secs(2_000_000_000),
    );
    let (_, three) = spx::pack(&other, &PackOptions::default()).unwrap();
    assert_eq!(one, three);

    // Through the CLI as well.
    let out1 = a.path().join("x1.spx");
    let out2 = a.path().join("x2.spx");
    for out in [&out1, &out2] {
        let o = common::run(&["pack", dir.to_str().unwrap(), "-o", out.to_str().unwrap()]);
        assert_eq!(common::code(&o), 0, "{}", common::stderr(&o));
    }
    assert_eq!(std::fs::read(&out1).unwrap(), std::fs::read(&out2).unwrap());
    assert_eq!(std::fs::read(&out1).unwrap(), one);
}

#[test]
fn contents_and_manifest() {
    let a = tempfile::tempdir().unwrap();
    let dir = common::plugin_dir(a.path(), common::MANIFEST);
    let (_, bytes) = spx::pack(&dir, &PackOptions::default()).unwrap();
    let p = spx::open_bytes(&bytes).unwrap();
    let names: Vec<&str> = p.files.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "LICENSE",
            "MANIFEST.sha256",
            "README.md",
            "client/assets/style.css",
            "client/index.js",
            "demo/trades.json",
            "i18n/en.json",
            "i18n/zh.json",
            "migrations/0001_init.sql",
            "plugin.toml",
            "plugin.wasm",
        ]
    );
    let m = String::from_utf8(p.files["MANIFEST.sha256"].clone()).unwrap();
    assert_eq!(m.lines().count(), names.len() - 1);
    for line in m.lines() {
        let (hash, path) = line.split_once("  ").unwrap();
        assert_eq!(hash, spx::sha256_hex(&p.files[path]));
    }
    assert_eq!(p.manifest.id, "acme.heatmap");
    assert_eq!(p.file_name(), "acme.heatmap-1.0.0.spx");
    // The package itself lints clean.
    let d = sp_plugin::lint::lint_files(
        &p.files,
        sp_plugin::lint::Origin::Package,
        Default::default(),
    );
    assert!(d.iter().all(|x| !x.is_error()), "{d:?}");
}

#[test]
fn readable_by_standard_unzip_layout() {
    // Local header of the first entry: signature, stored, fixed 1980-01-01 date.
    let a = tempfile::tempdir().unwrap();
    let dir = common::plugin_dir(a.path(), common::MANIFEST);
    let (_, bytes) = spx::pack(&dir, &PackOptions::default()).unwrap();
    assert_eq!(&bytes[0..4], b"PK\x03\x04");
    assert_eq!(&bytes[8..10], &[0, 0]); // method stored
    assert_eq!(&bytes[10..14], &[0, 0, 0x21, 0]); // time 00:00, date 1980-01-01
    assert_eq!(&bytes[bytes.len() - 22..bytes.len() - 18], b"PK\x05\x06");
}

#[test]
fn tampering_is_detected() {
    let a = tempfile::tempdir().unwrap();
    let dir = common::plugin_dir(a.path(), common::MANIFEST);
    let (_, files) = spx::collect(&dir, &PackOptions::default()).unwrap();
    let good = spx::pack_files(files.clone()).unwrap();

    // Swap plugin.wasm but keep the old MANIFEST.sha256.
    let mut f = spx::read_zip(&good).unwrap();
    f.insert("plugin.wasm".into(), b"\0asm\x0d\0\x01\0evil".to_vec());
    let swapped = spx::write_zip(&f).unwrap();
    assert!(spx::open_bytes(&swapped)
        .unwrap_err()
        .to_string()
        .contains("MANIFEST.sha256"));

    // An extra file not listed in MANIFEST.sha256.
    let mut f = spx::read_zip(&good).unwrap();
    f.insert("client/evil.js".into(), b"eval(1)".to_vec());
    assert!(spx::open_bytes(&spx::write_zip(&f).unwrap()).is_err());

    // A flipped byte inside a stored entry breaks the canonical re-encoding (CRC).
    let mut flipped = good.clone();
    let at = good
        .windows(6)
        .position(|w| w == b"MIT\n#\x20")
        .unwrap_or(200);
    flipped[at] ^= 0x20;
    assert!(spx::open_bytes(&flipped).is_err());

    // Trailing garbage, prepended data.
    let mut trailing = good.clone();
    trailing.extend_from_slice(b"x");
    assert!(spx::open_bytes(&trailing).is_err());
}

#[test]
fn symlinks_and_missing_bundle_are_refused() {
    let a = tempfile::tempdir().unwrap();
    let dir = common::plugin_dir(a.path(), common::MANIFEST);
    std::fs::remove_file(dir.join("client/dist/index.js")).unwrap();
    assert!(spx::pack(&dir, &PackOptions::default()).is_err());

    #[cfg(unix)]
    {
        let b = tempfile::tempdir().unwrap();
        let dir = common::plugin_dir(b.path(), common::MANIFEST);
        std::os::unix::fs::symlink("/etc/passwd", dir.join("demo/passwd")).unwrap();
        let e = spx::pack(&dir, &PackOptions::default()).unwrap_err();
        assert!(e.to_string().contains("symlink"), "{e}");
    }
}
