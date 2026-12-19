//! `diff-perms`: added/removed/widened permissions, risk labels, exit codes.

mod common;

use sp_plugin::diff::{self, Change, EXIT_SAME, EXIT_WIDENED, EXIT_WIDENED_HIGH};
use sp_plugin::manifest::{parse, Risk};

fn m(perms: &str) -> sp_plugin::manifest::Manifest {
    parse(&common::MANIFEST.replace("read = [\"trades\"]\nui = [\"dashboard.card\"]", perms))
        .unwrap()
}

#[test]
fn library_diff() {
    let old = m("read = [\"trades{accounts=[main]}\"]\nui = [\"dashboard.card\"]");
    let new = m("read = [\"trades\", \"accounts.labels\"]\nnet = [\"api.acme.io\"]\nnotify = true");
    let d = diff::diff(Some(&old), &new);
    let find = |p: &str| {
        d.lines
            .iter()
            .find(|l| l.permission == p)
            .unwrap_or_else(|| panic!("{p}: {:?}", d.lines))
    };
    assert_eq!(find("read:accounts.labels").change, Change::Added);
    assert_eq!(find("read:accounts.labels").risk, Risk::High);
    assert_eq!(find("net:api.acme.io").risk, Risk::High);
    assert_eq!(find("notify:send").risk, Risk::Low);
    assert_eq!(find("read:trades").change, Change::Widened);
    assert_eq!(
        find("read:trades").previous.as_deref(),
        Some("read:trades{accounts=[main]}")
    );
    assert_eq!(find("ui:dashboard.card").change, Change::Removed);
    assert_eq!(d.exit_code(), EXIT_WIDENED_HIGH);

    // Order: added first, high risk first within a group.
    assert_eq!(d.lines[0].change, Change::Added);
    assert_eq!(d.lines[0].risk, Risk::High);

    // Going back re-adds the low-risk ui slot and narrows the rest.
    assert_eq!(diff::diff(Some(&new), &old).exit_code(), EXIT_WIDENED);
    assert_eq!(diff::diff(Some(&old), &old).exit_code(), EXIT_SAME);
    let medium = m("read = [\"trades{accounts=[main]}\", \"notes\"]\nui = [\"dashboard.card\"]");
    assert_eq!(diff::diff(Some(&old), &medium).exit_code(), EXIT_WIDENED);
}

#[test]
fn high_risk_table() {
    for (perm, high) in [
        ("secrets = [\"sign:exchange\"]", true),
        ("net = [\"api.acme.io\"]", true),
        ("write = [\"rules\"]", true),
        ("routes = [\"hook\"]", true),
        ("read = [\"accounts.labels\"]", true),
        ("routes = [\"api\"]", false),
        ("write = [\"notes\"]", false),
        ("read = [\"accounts\"]", false),
    ] {
        let d = diff::diff(None, &m(perm));
        assert_eq!(d.exit_code() == EXIT_WIDENED_HIGH, high, "{perm}");
    }
}

#[test]
fn llm_purpose_change_is_flagged() {
    let a = m("llm = { use = true, purpose = { zh = \"总结\", en = \"Summaries\" } }");
    let b = m("llm = { use = true, purpose = { zh = \"总结\", en = \"Anything\" } }");
    let d = diff::diff(Some(&a), &b);
    assert!(d.llm_purpose_changed);
    assert_eq!(d.exit_code(), EXIT_SAME);
    assert!(d.needs_review());
}

#[test]
fn cli_exit_codes_and_formats() {
    let t = tempfile::tempdir().unwrap();
    let old = t.path().join("old.toml");
    let new = t.path().join("new.toml");
    std::fs::write(&old, common::MANIFEST).unwrap();
    std::fs::write(
        &new,
        common::MANIFEST.replace(
            "read = [\"trades\"]",
            "read = [\"trades\"]\nsecrets = [\"sign:exchange\"]",
        ),
    )
    .unwrap();

    let o = common::run(&["diff-perms", old.to_str().unwrap(), new.to_str().unwrap()]);
    assert_eq!(common::code(&o), EXIT_WIDENED_HIGH);
    assert!(common::stdout(&o).contains("+ [high  ] secrets:sign:exchange"));

    let o = common::run(&[
        "diff-perms",
        new.to_str().unwrap(),
        old.to_str().unwrap(),
        "--format",
        "markdown",
    ]);
    assert_eq!(common::code(&o), EXIT_SAME);
    assert!(common::stdout(&o).contains("| removed | `secrets:sign:exchange` |"));

    let o = common::run(&[
        "diff-perms",
        "none",
        old.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_eq!(common::code(&o), EXIT_WIDENED);
    let v: serde_json::Value = serde_json::from_str(&common::stdout(&o)).unwrap();
    assert_eq!(v["widened_risk"], "medium");

    let o = common::run(&["diff-perms", "missing.toml", old.to_str().unwrap()]);
    assert_eq!(common::code(&o), 1);
}
