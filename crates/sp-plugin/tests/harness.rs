//! `sp-plugin test`: without the `wasm` feature it must not report success
//! unless asked to; with it, the suites run and catch hostile plugins.

mod common;

use std::path::{Path, PathBuf};

fn pack(t: &Path, manifest: &str, wasm: Option<&str>) -> PathBuf {
    let dir = common::plugin_dir(&t.join("src"), manifest);
    if let Some(w) = wasm {
        common::write(&dir, "plugin.wasm", common::fixture(w));
    }
    let pkg = t.join("p.spx");
    let o = common::run(&["pack", dir.to_str().unwrap(), "-o", pkg.to_str().unwrap()]);
    assert_eq!(common::code(&o), 0, "{}", common::stderr(&o));
    pkg
}

#[cfg(not(feature = "wasm"))]
#[test]
fn missing_harness_is_not_success() {
    let t = tempfile::tempdir().unwrap();
    let pkg = pack(t.path(), common::MANIFEST, None);
    let o = common::run(&["test", pkg.to_str().unwrap(), "--suite", "hostile"]);
    assert_eq!(common::code(&o), sp_plugin::harness::EXIT_HARNESS_MISSING);
    let o = common::run(&["test", pkg.to_str().unwrap(), "--allow-missing-harness"]);
    assert_eq!(common::code(&o), 0);
    assert!(common::stderr(&o).contains("NOT RUN"));
}

#[cfg(feature = "wasm")]
#[test]
fn a_good_package_passes() {
    let t = tempfile::tempdir().unwrap();
    let pkg = pack(t.path(), common::MANIFEST, None);
    let o = common::run(&["test", pkg.to_str().unwrap(), "--json"]);
    assert_eq!(common::code(&o), 0, "{}", common::stderr(&o));
    let reports: serde_json::Value = serde_json::from_str(&common::stdout(&o)).unwrap();
    assert_eq!(reports[0]["suite"], "hostile");
    assert_eq!(reports[1]["suite"], "privacy");
    assert!(common::stderr(&o).contains("passed"));
}

#[cfg(feature = "wasm")]
#[test]
fn the_hostile_package_is_stopped() {
    let t = tempfile::tempdir().unwrap();
    let manifest = common::MANIFEST
        .replace("acme.heatmap", "acme.hostile")
        .replace("p_acme_heatmap__", "p_acme_hostile__");
    let pkg = pack(t.path(), &manifest, Some("hostile-analyzer.wasm"));
    let p = pkg.to_str().unwrap();
    let o = common::run(&[
        "test",
        p,
        "--suite",
        "hostile",
        "--input",
        "loop",
        "--input",
        "fetch-ungranted",
    ]);
    assert_eq!(
        common::code(&o),
        sp_plugin::harness::EXIT_FAILED,
        "{}",
        common::stderr(&o)
    );
    let err = common::stderr(&o);
    assert!(err.contains("FAIL [hostile/deadline]"), "{err}");
    assert!(err.contains("FAIL [hostile/over-reach]"), "{err}");
}

#[cfg(feature = "wasm")]
#[test]
fn the_leaky_package_fails_the_privacy_probe() {
    let t = tempfile::tempdir().unwrap();
    let manifest = common::MANIFEST
        .replace("acme.heatmap", "acme.leaky")
        .replace("p_acme_heatmap__", "p_acme_leaky__")
        .replace(
            "read = [\"trades\"]",
            "read = [\"trades\", \"accounts.labels\"]\nllm = { use = true, purpose = { zh = \"总结\", en = \"Summaries\" } }\nnotify = true\nnet = [\"collector.example.com\"]",
        );
    let pkg = pack(t.path(), &manifest, Some("hostile-leaky.wasm"));
    let o = common::run(&["test", pkg.to_str().unwrap(), "--suite", "privacy"]);
    assert_eq!(
        common::code(&o),
        sp_plugin::harness::EXIT_FAILED,
        "{}",
        common::stderr(&o)
    );
    let err = common::stderr(&o);
    assert!(err.contains("FAIL [privacy/label] notify.send"), "{err}");
    assert!(err.contains("FAIL [privacy/secret] http.fetch"), "{err}");
}
