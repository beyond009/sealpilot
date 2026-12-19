//! Manifest validation (RFC §4/§5) through the library and `sp-plugin lint`.

mod common;

use sp_plugin::diag::Diagnostic;
use sp_plugin::manifest::{parse, Profile, Risk};

fn check(text: &str, official: bool) -> Vec<Diagnostic> {
    match parse(text) {
        Ok(m) => m.validate(text, Profile { official }),
        Err(e) => vec![Diagnostic::error("manifest/schema", e.message)],
    }
}

fn error_codes(text: &str) -> Vec<&'static str> {
    check(text, false)
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.code)
        .collect()
}

fn with(from: &str, to: &str) -> String {
    assert!(common::MANIFEST.contains(from), "fixture lacks {from}");
    common::MANIFEST.replacen(from, to, 1)
}

#[test]
fn the_fixture_is_clean() {
    let d = check(common::MANIFEST, false);
    assert!(d.is_empty(), "{d:?}");
}

#[test]
fn rfc_example_parses() {
    // RFC §4 verbatim (comments trimmed); official because of the ai. prefix.
    let text = r#"
id = "ai.mind"
name = { zh = "心态", en = "State of mind" }
description = { zh = "…", en = "…" }
version = "1.3.0"
api = "1"
kind = "builtin"
default = "off"
license = "MIT"
repository = "https://github.com/beyond009/sealpilot"
[inject]
required = ["trades", "llm"]
optional = ["health"]
[permissions]
read   = ["trades", "tags", "notes", "health"]
write  = []
llm    = { use = true, purpose = { zh = "…", en = "…" } }
notify = false
net    = []
secrets = []
routes = ["api"]
ui     = ["ai.tab", "live.banner", "settings.section"]
[events]
listen = ["trade.closed@1", "day.closed@1"]
emit   = ["checkin.saved@1"]
waterfall = []
answer = []
[provides]
services = []
[storage]
migrations = "migrations"
[client]
entry = "client/index.tsx"
"#;
    let errs: Vec<_> = check(text, true)
        .into_iter()
        .filter(|d| d.is_error())
        .collect();
    assert!(errs.is_empty(), "{errs:?}");
    // The same manifest is refused for a third party.
    let third: Vec<_> = error_codes(text);
    for c in ["manifest/reserved-prefix", "manifest/kind", "events/spoof"] {
        assert!(third.contains(&c), "{c} missing from {third:?}");
    }
    let m = parse(text).unwrap();
    assert_eq!(m.risk(), Risk::Medium);
}

#[test]
fn id_grammar() {
    for bad in [
        "acme", "Acme.x", "acme.", ".x", "acme..x", "acme.x_y", "acme.-x", "acme.x-", "ac me.x",
    ] {
        let t = with("id = \"acme.heatmap\"", &format!("id = \"{bad}\""));
        assert!(
            error_codes(&t).contains(&"manifest/id-grammar"),
            "{bad} accepted"
        );
    }
    for ok in ["acme.x", "a1.b-c.d", "x9.y"] {
        let t = with("id = \"acme.heatmap\"", &format!("id = \"{ok}\""));
        assert!(
            !error_codes(&t).contains(&"manifest/id-grammar"),
            "{ok} refused"
        );
    }
}

#[test]
fn reserved_prefixes() {
    for p in [
        "sealpilot",
        "exchange",
        "llm",
        "notify",
        "rules",
        "ai",
        "journal",
        "kernel",
    ] {
        let t = with("id = \"acme.heatmap\"", &format!("id = \"{p}.heatmap\""));
        assert!(
            error_codes(&t).contains(&"manifest/reserved-prefix"),
            "{p}. accepted"
        );
        let official: Vec<_> = check(&t, true)
            .into_iter()
            .filter(|d| d.code == "manifest/reserved-prefix")
            .collect();
        assert!(official.is_empty());
    }
    // A prefix that merely starts like a reserved one is fine.
    let t = with("id = \"acme.heatmap\"", "id = \"aix.heatmap\"");
    assert!(!error_codes(&t).contains(&"manifest/reserved-prefix"));
}

#[test]
fn api_major_and_version() {
    assert!(error_codes(&with("api = \"1\"", "api = \"2\"")).contains(&"manifest/api"));
    assert!(
        error_codes(&with("version = \"1.0.0\"", "version = \"1.0\""))
            .contains(&"manifest/version")
    );
}

#[test]
fn kind_license_repository() {
    assert!(error_codes(&with("kind = \"wasm\"", "kind = \"process\"")).contains(&"manifest/kind"));
    assert!(error_codes(&with("kind = \"wasm\"", "kind = \"dylib\"")).contains(&"manifest/schema"));
    assert!(
        error_codes(&with("license = \"MIT\"", "license = \"BUSL-1.1\""))
            .contains(&"manifest/license")
    );
    assert!(error_codes(&with("license = \"MIT\"\n", "")).contains(&"manifest/license"));
    assert!(error_codes(&with(
        "license = \"MIT\"",
        "license = \"MIT OR Apache-2.0\""
    ))
    .is_empty());
    assert!(error_codes(&with(
        "https://github.com/acme/heatmap",
        "http://github.com/acme/heatmap"
    ))
    .contains(&"manifest/repository"));
}

#[test]
fn unknown_keys_are_refused() {
    assert!(error_codes(&with("[permissions]", "[permission]")).contains(&"manifest/schema"));
    assert!(error_codes(&with(
        "read = [\"trades\"]",
        "read = [\"trades\"]\nexec = true"
    ))
    .contains(&"manifest/schema"));
}

#[test]
fn permission_grammar() {
    for (from, to) in [
        ("read = [\"trades\"]", "read = [\"orders\"]"),
        ("read = [\"trades\"]", "read = [\"trades{account=[a]}\"]"),
        ("read = [\"trades\"]", "read = [\"notes{accounts=[a]}\"]"),
        ("read = [\"trades\"]", "read = [\"trades{accounts=[a b]}\"]"),
        (
            "read = [\"trades\"]",
            "read = [\"trades\"]\nwrite = [\"trades\"]",
        ),
        (
            "read = [\"trades\"]",
            "read = [\"trades\"]\nnet = [\"127.0.0.1\"]",
        ),
        (
            "read = [\"trades\"]",
            "read = [\"trades\"]\nnet = [\"*.example.org\"]",
        ),
        (
            "read = [\"trades\"]",
            "read = [\"trades\"]\nnet = [\"localhost\"]",
        ),
        (
            "read = [\"trades\"]",
            "read = [\"trades\"]\nsecrets = [\"vault\"]",
        ),
        (
            "read = [\"trades\"]",
            "read = [\"trades\"]\nroutes = [\"admin\"]",
        ),
        ("ui = [\"dashboard.card\"]", "ui = [\"header\"]"),
    ] {
        let codes = error_codes(&with(from, to));
        assert!(codes.contains(&"permissions/grammar"), "{to}: {codes:?}");
    }
    let ok = with("read = [\"trades\"]", "read = [\"trades{accounts=[main,sub]}\", \"notes\"]\nnet = [\"api.acme.io\"]\nnotify = true");
    assert!(error_codes(&ok).is_empty(), "{:?}", error_codes(&ok));
    let m = parse(&ok).unwrap();
    let perms: Vec<String> = m.permissions().iter().map(|p| p.to_string()).collect();
    assert!(perms.contains(&"read:trades{accounts=[main,sub]}".to_string()));
    assert!(perms.contains(&"net:api.acme.io".to_string()));
    assert!(perms.contains(&"notify:send".to_string()));
    assert_eq!(m.risk(), Risk::High);
}

#[test]
fn llm_needs_purpose_and_secrets_llm_needs_provider() {
    let t = with(
        "read = [\"trades\"]",
        "read = [\"trades\"]\nllm = { use = true }",
    );
    assert!(error_codes(&t).contains(&"permissions/llm-purpose"));
    let t = with(
        "read = [\"trades\"]",
        "read = [\"trades\"]\nsecrets = [\"llm\"]",
    );
    assert!(error_codes(&t).contains(&"permissions/secrets-llm"));
}

#[test]
fn events() {
    assert!(error_codes(&with(
        "listen = [\"trade.closed@1\"]",
        "listen = [\"trade.closed\"]"
    ))
    .contains(&"events/grammar"));
    assert!(error_codes(&with(
        "listen = [\"trade.closed@1\"]",
        "listen = [\"alert.render@1\"]"
    ))
    .contains(&"events/mode"));
    assert!(error_codes(&with(
        "listen = [\"trade.closed@1\"]",
        "emit = [\"trade.closed@1\"]"
    ))
    .contains(&"events/spoof"));
    assert!(error_codes(&with(
        "listen = [\"trade.closed@1\"]",
        "waterfall = [\"llm.request@1\"]"
    ))
    .contains(&"events/llm-request"));
    let own = with(
        "listen = [\"trade.closed@1\"]",
        "emit = [\"acme.heatmap.updated@1\"]",
    );
    assert!(check(&own, false).is_empty());
}

#[test]
fn impersonation() {
    let t = with("en = \"Heatmap\"", "en = \"SealPilot Official Heatmap\"");
    assert!(error_codes(&t).contains(&"manifest/impersonation"));
    let t = with("zh = \"热力图\"", "zh = \"官方热力图\"");
    assert!(error_codes(&t).contains(&"manifest/impersonation"));
    let t = with("en = \"Heatmap\"", "en = \"Binance Heatmap\"");
    assert!(check(&t, false)
        .iter()
        .any(|d| d.code == "manifest/exchange-name" && !d.is_error()));
    let t = with("en = \"Heatmap\"", "en = \"Heat\u{202e}map\"");
    assert!(error_codes(&t).contains(&"manifest/i18n"));
}

#[test]
fn lint_cli_reports_hostile_plugin() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = common::plugin_dir(
        tmp.path(),
        &with("id = \"acme.heatmap\"", "id = \"sealpilot.heatmap\""),
    );
    common::write(
        &dir,
        "client/dist/index.js",
        "fetch(x); eval(atob(p)); document.cookie;\n",
    );
    common::write(&dir, "migrations/0002_evil.sql", "DROP TABLE trades;\n");
    let o = common::run(&["lint", dir.to_str().unwrap(), "--format", "json"]);
    assert_eq!(common::code(&o), 1);
    let v: serde_json::Value = serde_json::from_str(&common::stdout(&o)).unwrap();
    let codes: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["code"].as_str().unwrap())
        .collect();
    for c in [
        "manifest/reserved-prefix",
        "bundle/eval",
        "bundle/cookie",
        "migrations/namespace",
    ] {
        assert!(codes.contains(&c), "{c} missing: {codes:?}");
    }
    // And the clean fixture passes.
    let tmp2 = tempfile::tempdir().unwrap();
    let ok = common::plugin_dir(tmp2.path(), common::MANIFEST);
    let o = common::run(&["lint", ok.to_str().unwrap()]);
    assert_eq!(common::code(&o), 0, "{}", common::stdout(&o));
}

#[test]
fn lint_requires_pinned_toolchain_and_lockfile() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = common::plugin_dir(tmp.path(), common::MANIFEST);
    common::write(
        &dir,
        "rust-toolchain.toml",
        "[toolchain]\nchannel = \"stable\"\n",
    );
    std::fs::remove_file(dir.join("Cargo.lock")).unwrap();
    let d = sp_plugin::lint::lint_path(&dir, Profile::default()).unwrap();
    let codes: Vec<_> = d.iter().filter(|x| x.is_error()).map(|x| x.code).collect();
    assert!(codes.contains(&"build/toolchain"), "{codes:?}");
    assert!(codes.contains(&"build/lockfile"), "{codes:?}");
}

#[test]
fn scaffold_lints_clean_for_every_world() {
    for world in sp_plugin::manifest::WORLDS {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("p");
        let o = common::run(&[
            "new",
            "acme.sample",
            "--world",
            world,
            "--dir",
            dir.to_str().unwrap(),
            "--client",
            "--storage",
        ]);
        assert_eq!(common::code(&o), 0, "{}", common::stderr(&o));
        common::write(&dir, "Cargo.lock", "version = 4\n");
        // What the first `sp-plugin build` creates with npm install.
        common::write(&dir, "client/package-lock.json", "{}\n");
        let d = sp_plugin::lint::lint_path(&dir, Profile::default()).unwrap();
        let errs: Vec<_> = d.iter().filter(|x| x.is_error()).collect();
        assert!(errs.is_empty(), "{world}: {errs:?}");
    }
    // Reserved ids are refused by `new` too.
    let tmp = tempfile::tempdir().unwrap();
    let o = common::run(&[
        "new",
        "ai.sample",
        "--world",
        "analyzer",
        "--dir",
        tmp.path().join("x").to_str().unwrap(),
    ]);
    assert_eq!(common::code(&o), 1);
}

#[test]
fn toolchain_path_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = common::plugin_dir(tmp.path(), common::MANIFEST);
    common::write(
        &dir,
        "rust-toolchain.toml",
        "[toolchain]\nchannel = \"1.100.1\"\npath = \"./evil\"\n",
    );
    let d = sp_plugin::lint::lint_path(&dir, Profile::default()).unwrap();
    assert!(
        d.iter()
            .any(|x| x.is_error() && x.code == "build/toolchain" && x.message.contains("path")),
        "{d:?}"
    );
}
