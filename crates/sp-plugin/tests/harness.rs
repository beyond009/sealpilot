//! The `test` placeholder must not report success unless asked to.

mod common;

#[test]
fn missing_harness_is_not_success() {
    let t = tempfile::tempdir().unwrap();
    let dir = common::plugin_dir(&t.path().join("src"), common::MANIFEST);
    let pkg = t.path().join("p.spx");
    assert_eq!(
        common::code(&common::run(&[
            "pack",
            dir.to_str().unwrap(),
            "-o",
            pkg.to_str().unwrap()
        ])),
        0
    );
    let o = common::run(&["test", pkg.to_str().unwrap(), "--suite", "hostile"]);
    assert_eq!(common::code(&o), sp_plugin::harness::EXIT_HARNESS_MISSING);
    let o = common::run(&["test", pkg.to_str().unwrap(), "--allow-missing-harness"]);
    assert_eq!(common::code(&o), 0);
    assert!(common::stderr(&o).contains("NOT RUN"));
}
