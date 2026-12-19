//! `index build`, `index sign`, `revoke`.

mod common;

use sp_plugin::index::{self, BuildOptions, Index};
use sp_plugin::spx::{self, PackOptions};
use std::path::Path;

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn package(dir: &Path, out: &Path, version: &str, extra: &str) {
    let manifest = common::MANIFEST
        .replace("version = \"1.0.0\"", &format!("version = \"{version}\""))
        .replace(
            "read = [\"trades\"]",
            &format!("read = [\"trades\"]\n{extra}"),
        );
    let src = common::plugin_dir(dir, &manifest);
    let (m, bytes) = spx::pack(&src, &PackOptions::default()).unwrap();
    std::fs::create_dir_all(out).unwrap();
    std::fs::write(out.join(spx::file_name(&m.id, &m.version)), bytes).unwrap();
}

fn entry(dir: &Path, id: &str, version: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join(format!("{id}.toml")),
        format!("repo = \"https://github.com/acme/heatmap\"\ncommit = \"{COMMIT}\"\nversion = \"{version}\"\ncategory = \"analytics\"\n"),
    )
    .unwrap();
}

fn opts(entries: &Path) -> BuildOptions {
    BuildOptions {
        base_url: "https://github.com/o/r/releases/download/{tag}/{file}".into(),
        attestation_url: Some(
            "https://api.github.com/repos/o/r/attestations/sha256:{sha256}".into(),
        ),
        entries_dir: Some(entries.to_path_buf()),
        previous: None,
        published_at: "2026-12-19T00:00:00Z".into(),
        generated_at: "2026-12-19T00:00:00Z".into(),
    }
}

#[test]
fn build_index() {
    let t = tempfile::tempdir().unwrap();
    let out = t.path().join("out");
    let entries = t.path().join("plugins");
    package(
        &t.path().join("src1"),
        &out,
        "1.0.0",
        "net = [\"api.acme.io\"]",
    );
    entry(&entries, "acme.heatmap", "1.0.0");

    let idx = index::build(&index::spx_files(&out).unwrap(), &opts(&entries)).unwrap();
    assert_eq!(idx.schema, 1);
    assert_eq!(idx.plugins.len(), 1);
    let e = &idx.plugins[0];
    assert_eq!(e.id, "acme.heatmap");
    assert_eq!(e.name.zh, "热力图");
    assert_eq!(e.version, "1.0.0");
    assert_eq!(e.commit.as_deref(), Some(COMMIT));
    assert_eq!(e.category.as_deref(), Some("analytics"));
    assert_eq!(e.license.as_deref(), Some("MIT"));
    assert_eq!(
        e.url,
        "https://github.com/o/r/releases/download/acme.heatmap-v1.0.0/acme.heatmap-1.0.0.spx"
    );
    assert_eq!(e.signature_url, format!("{}.minisig", e.url));
    assert_eq!(
        e.sha256,
        spx::sha256_hex(&std::fs::read(out.join("acme.heatmap-1.0.0.spx")).unwrap())
    );
    assert!(e.attestation_url.as_ref().unwrap().ends_with(&e.sha256));
    assert_eq!(e.risk, sp_plugin::manifest::Risk::High);
    let perms: Vec<_> = e
        .permissions
        .iter()
        .map(|p| p.permission.as_str())
        .collect();
    assert_eq!(
        perms,
        ["read:trades", "net:api.acme.io", "ui:dashboard.card"]
    );

    // Deterministic.
    let again = index::build(&index::spx_files(&out).unwrap(), &opts(&entries)).unwrap();
    assert_eq!(index::to_json(&idx), index::to_json(&again));

    // A second version merges with the previous index; newest first.
    let out2 = t.path().join("out2");
    package(&t.path().join("src2"), &out2, "1.1.0", "");
    entry(&entries, "acme.heatmap", "1.1.0");
    let mut o = opts(&entries);
    o.previous = Some(idx.clone());
    o.published_at = "2026-12-20T00:00:00Z".into();
    let merged = index::build(&index::spx_files(&out2).unwrap(), &o).unwrap();
    let versions: Vec<_> = merged
        .plugins
        .iter()
        .map(|p| (p.version.as_str(), p.published_at.as_str()))
        .collect();
    assert_eq!(
        versions,
        [
            ("1.1.0", "2026-12-20T00:00:00Z"),
            ("1.0.0", "2026-12-19T00:00:00Z")
        ]
    );

    // Re-listing an existing version with different bytes is refused.
    let out3 = t.path().join("out3");
    package(&t.path().join("src3"), &out3, "1.1.0", "notify = true");
    let mut o = opts(&entries);
    o.previous = Some(merged.clone());
    let err = index::build(&index::spx_files(&out3).unwrap(), &o).unwrap_err();
    assert!(err.to_string().contains("immutable"), "{err}");

    // Removing the entry file delists the plugin.
    std::fs::remove_file(entries.join("acme.heatmap.toml")).unwrap();
    let mut o = opts(&entries);
    o.previous = Some(merged);
    let empty = index::build(&[], &o).unwrap();
    assert!(empty.plugins.is_empty());
}

#[test]
fn index_needs_entry_and_matching_version() {
    let t = tempfile::tempdir().unwrap();
    let out = t.path().join("out");
    let entries = t.path().join("plugins");
    package(&t.path().join("src"), &out, "1.0.0", "");
    std::fs::create_dir_all(&entries).unwrap();
    assert!(index::build(&index::spx_files(&out).unwrap(), &opts(&entries)).is_err());
    entry(&entries, "acme.heatmap", "2.0.0");
    assert!(index::build(&index::spx_files(&out).unwrap(), &opts(&entries)).is_err());
}

#[test]
fn cli_index_sign_verify_and_revoke() {
    let t = tempfile::tempdir().unwrap();
    let out = t.path().join("out");
    let entries = t.path().join("plugins");
    package(&t.path().join("src"), &out, "1.0.0", "");
    entry(&entries, "acme.heatmap", "1.0.0");
    let key = t.path().join("k");
    assert_eq!(
        common::code(&common::run(&["keygen", "-o", key.to_str().unwrap()])),
        0
    );
    let (sk, pk) = (key.with_extension("key"), key.with_extension("pub"));
    let site = t.path().join("site");
    std::fs::create_dir_all(&site).unwrap();
    let idx = site.join("index.json");

    let o = common::run(&[
        "index",
        "build",
        out.to_str().unwrap(),
        "--base-url",
        "https://example.org/dl",
        "--entries",
        entries.to_str().unwrap(),
        "--published-at",
        "2026-12-19T00:00:00Z",
        "--generated-at",
        "2026-12-19T00:00:00Z",
        "-o",
        idx.to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 0, "{}", common::stderr(&o));
    let parsed: Index = serde_json::from_str(&std::fs::read_to_string(&idx).unwrap()).unwrap();
    assert_eq!(
        parsed.plugins[0].url,
        "https://example.org/dl/acme.heatmap-1.0.0.spx"
    );

    // revoked.json: add, sign both, verify both.
    let rev = site.join("revoked.json");
    let o = common::run(&[
        "revoke",
        "add",
        rev.to_str().unwrap(),
        "--id",
        "acme.heatmap",
        "--version",
        "1.0.0",
        "--reason",
        "sends notes to an undeclared host",
        "--at",
        "2026-12-21T00:00:00Z",
    ]);
    assert_eq!(common::code(&o), 0, "{}", common::stderr(&o));
    let o = common::run(&[
        "index",
        "sign",
        idx.to_str().unwrap(),
        rev.to_str().unwrap(),
        "--key",
        sk.to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 0, "{}", common::stderr(&o));
    for f in [&idx, &rev] {
        let o = common::run(&[
            "verify",
            f.to_str().unwrap(),
            "--pubkey",
            pk.to_str().unwrap(),
        ]);
        assert_eq!(common::code(&o), 0, "{}", common::stderr(&o));
    }
    let r = index::Revoked::parse(&std::fs::read_to_string(&rev).unwrap()).unwrap();
    assert_eq!(r.revoked[0].versions, ["1.0.0"]);
    assert_eq!(r.updated_at, "2026-12-21T00:00:00Z");

    let pkg = out.join("acme.heatmap-1.0.0.spx");
    let o = common::run(&[
        "revoke",
        "check",
        rev.to_str().unwrap(),
        pkg.to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 4);

    // A tampered revoked.json (someone removes an entry) fails verification.
    let mut text = std::fs::read_to_string(&rev).unwrap();
    text = text.replace("acme.heatmap", "acme.other");
    std::fs::write(&rev, text).unwrap();
    let o = common::run(&[
        "verify",
        rev.to_str().unwrap(),
        "--pubkey",
        pk.to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 1);

    // --previous must verify against the marketplace key.
    let o = common::run(&[
        "index",
        "build",
        out.to_str().unwrap(),
        "--base-url",
        "https://example.org/dl",
        "--previous",
        idx.to_str().unwrap(),
        "--pubkey",
        pk.to_str().unwrap(),
        "-o",
        t.path().join("i2.json").to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 0, "{}", common::stderr(&o));
    std::fs::write(
        &idx,
        std::fs::read_to_string(&idx)
            .unwrap()
            .replace("analytics", "ai"),
    )
    .unwrap();
    let o = common::run(&[
        "index",
        "build",
        out.to_str().unwrap(),
        "--base-url",
        "https://example.org/dl",
        "--previous",
        idx.to_str().unwrap(),
        "--pubkey",
        pk.to_str().unwrap(),
        "-o",
        t.path().join("i3.json").to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 1);
}

#[test]
fn entry_lint_cli() {
    let t = tempfile::tempdir().unwrap();
    let plugins = t.path().join("plugins");
    entry(&plugins, "acme.heatmap", "1.0.0");
    entry(&plugins, "acme.heat-map", "1.0.0");
    let o = common::run(&[
        "entry",
        "lint",
        plugins.join("acme.heatmap.toml").to_str().unwrap(),
        "--plugins-dir",
        plugins.to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 0, "{}", common::stdout(&o));
    let o = common::run(&[
        "entry",
        "lint",
        plugins.join("acme.heat-map.toml").to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 0);
    // acme.heat-map and acme.heat.map would collide; a.b-c vs a.b.c:
    entry(&plugins, "acme.heat.map", "1.0.0");
    let o = common::run(&[
        "entry",
        "lint",
        plugins.join("acme.heat.map.toml").to_str().unwrap(),
        "--plugins-dir",
        plugins.to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 1);
    assert!(common::stdout(&o).contains("entry/prefix-collision"));

    // With the manifest at the pinned commit.
    let src = common::plugin_dir(&t.path().join("src"), common::MANIFEST);
    let o = common::run(&[
        "entry",
        "lint",
        plugins.join("acme.heatmap.toml").to_str().unwrap(),
        "--manifest",
        src.join("plugin.toml").to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 0, "{}", common::stdout(&o));
    entry(&plugins, "acme.heatmap", "9.9.9");
    let o = common::run(&[
        "entry",
        "lint",
        plugins.join("acme.heatmap.toml").to_str().unwrap(),
        "--manifest",
        src.join("plugin.toml").to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 1);
    assert!(common::stdout(&o).contains("entry/version-mismatch"));
}

#[test]
fn entry_get_and_revoke_init() {
    let t = tempfile::tempdir().unwrap();
    let plugins = t.path().join("plugins");
    entry(&plugins, "acme.heatmap", "1.0.0");
    let f = plugins.join("acme.heatmap.toml");
    for (field, want) in [
        ("commit", COMMIT),
        ("version", "1.0.0"),
        ("id", "acme.heatmap"),
        ("repo", "https://github.com/acme/heatmap"),
    ] {
        let o = common::run(&["entry", "get", f.to_str().unwrap(), field]);
        assert_eq!(common::code(&o), 0);
        assert_eq!(common::stdout(&o).trim(), want);
    }
    std::fs::write(&f, "repo = \"https://github.com/acme/heatmap\"\ncommit = \"main\"\nversion = \"1.0.0\"\ncategory = \"ai\"\n").unwrap();
    assert_eq!(
        common::code(&common::run(&[
            "entry",
            "get",
            f.to_str().unwrap(),
            "commit"
        ])),
        1
    );

    let rev = t.path().join("revoked.json");
    let o = common::run(&[
        "revoke",
        "init",
        rev.to_str().unwrap(),
        "--at",
        "2026-12-19T00:00:00Z",
    ]);
    assert_eq!(common::code(&o), 0, "{}", common::stderr(&o));
    let r = index::Revoked::parse(&std::fs::read_to_string(&rev).unwrap()).unwrap();
    assert!(r.revoked.is_empty());
    assert_eq!(
        common::code(&common::run(&["revoke", "init", rev.to_str().unwrap()])),
        1
    );
}
