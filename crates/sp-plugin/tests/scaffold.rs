//! `sp-plugin new`: what the scaffold writes, and what lint says about it.

use sp_plugin::lint;
use sp_plugin::manifest::Profile;
use sp_plugin::scaffold::{self, NewOptions};
use std::path::{Path, PathBuf};

fn opts(dir: &Path, client: bool, sdk_path: Option<PathBuf>) -> NewOptions {
    NewOptions {
        id: "acme.heatmap".into(),
        world: "analyzer".into(),
        dir: Some(dir.to_path_buf()),
        client,
        storage: true,
        license: "MIT".into(),
        repository: None,
        official: false,
        sdk_path,
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn codes(dir: &Path) -> Vec<&'static str> {
    lint::lint_path(dir, Profile::default())
        .unwrap()
        .into_iter()
        .map(|d| d.code)
        .collect()
}

#[test]
fn default_sdk_is_the_git_dependency() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("p");
    scaffold::create(&opts(&dir, false, None)).unwrap();
    let cargo = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
    assert!(cargo.contains(&format!(
        "sealpilot-plugin = {{ git = \"{}\", version = \"{}\" }}",
        scaffold::SDK_GIT,
        scaffold::SDK_VERSION
    )));
    assert!(!cargo.contains("path ="));
    // Only the lockfile is missing until `cargo generate-lockfile`.
    std::fs::write(dir.join("Cargo.lock"), "version = 4\n").unwrap();
    assert_eq!(codes(&dir), Vec::<&str>::new());
}

#[test]
fn sdk_path_takes_the_repository_or_the_crate() {
    for p in [repo_root(), repo_root().join("crates/plugin-guest")] {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("p");
        scaffold::create(&opts(&dir, false, Some(p))).unwrap();
        let cargo = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
        let v: toml::Table = cargo.parse().unwrap();
        let dep = &v["dependencies"]["sealpilot-plugin"];
        let path = PathBuf::from(dep["path"].as_str().unwrap());
        assert!(path.is_absolute());
        assert_eq!(
            path,
            repo_root()
                .join("crates/plugin-guest")
                .canonicalize()
                .unwrap()
        );
        assert!(dep.get("git").is_none());
        // The switch back is spelled out in the file.
        assert!(cargo.contains(scaffold::SDK_GIT));
        std::fs::write(dir.join("Cargo.lock"), "version = 4\n").unwrap();
        assert_eq!(codes(&dir), vec!["build/path-dependency"]);
    }
}

#[test]
fn sdk_path_must_be_the_sdk() {
    let t = tempfile::tempdir().unwrap();
    let e = scaffold::create(&opts(&t.path().join("p"), false, Some(t.path().into())))
        .unwrap_err()
        .to_string();
    assert!(e.contains("not the guest SDK"), "{e}");
    assert!(!t.path().join("p").exists());
}

#[test]
fn client_builds_for_the_sandbox_and_needs_its_lockfile() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("p");
    scaffold::create(&opts(&dir, true, None)).unwrap();
    let pkg: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("client/package.json")).unwrap()).unwrap();
    assert_eq!(pkg["scripts"]["build"], "node build.mjs");
    assert_eq!(pkg["devDependencies"]["esbuild"], scaffold::ESBUILD_VERSION);
    let build = std::fs::read_to_string(dir.join("client/build.mjs")).unwrap();
    // Shared modules come from the sandbox runtime, not bare imports the frame cannot resolve.
    assert!(build.contains("globalThis.__sealpilot.modules"));
    assert!(build.contains("jsx: \"automatic\""));
    assert!(!build.contains("external"));

    std::fs::write(dir.join("Cargo.lock"), "version = 4\n").unwrap();
    assert_eq!(codes(&dir), vec!["client/lockfile"]);
    std::fs::write(dir.join("client/package-lock.json"), "{}\n").unwrap();
    assert_eq!(codes(&dir), Vec::<&str>::new());
}

#[test]
fn only_path_dependencies_outside_the_project_warn() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("p");
    scaffold::create(&opts(&dir, false, None)).unwrap();
    std::fs::write(dir.join("Cargo.lock"), "version = 4\n").unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        r#"[package]
name = "acme-heatmap"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
helper = { path = "helper" }
serde = "1"

[target.'cfg(target_arch = "wasm32")'.dependencies]
far = { path = "../far" }
"#,
    )
    .unwrap();
    let d = lint::lint_path(&dir, Profile::default()).unwrap();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code, "build/path-dependency");
    assert!(d[0].message.contains("`far`"));
}
