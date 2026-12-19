//! The suites `sp-plugin test` runs: good plugins pass, hostile and leaky ones are caught.

mod common;

use common::*;
use sealpilot_wasm_host::harness::{hostile_suite, privacy_probe, Canaries, Level, Subject};
use sealpilot_wasm_host::World;

fn stats() -> Subject {
    Subject {
        grants: grants(&["read:trades", "route:api"]),
        world: Some(World::Analyzer),
        listen: vec![("trade.closed".into(), 1)],
        remote: vec!["analyze".into()],
        ..Subject::new("acme.stats")
    }
}

fn codes(r: &sealpilot_wasm_host::harness::SuiteReport, level: Level) -> Vec<&'static str> {
    let mut v: Vec<_> = r
        .findings
        .iter()
        .filter(|f| f.level == level)
        .map(|f| f.code)
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

#[tokio::test]
async fn a_good_plugin_passes_both_suites() {
    let wasm = fixture("acme-stats");
    let r = hostile_suite(&wasm, &stats()).await;
    assert!(r.passed(), "{:#?}", r.findings);
    assert_eq!(r.world.as_deref(), Some("analyzer"));
    assert!(r.calls.len() > 10, "{:?}", r.calls);
    assert!(r.calls.iter().any(|c| c.call.starts_with("rpc analyze")));
    assert!(r.calls.iter().any(|c| c.call.contains("×8 concurrently")));
    let p = privacy_probe(&wasm, &stats(), &Canaries::default()).await;
    assert!(p.passed(), "{:#?}", p.findings);
}

#[tokio::test]
async fn the_hostile_plugin_is_caught() {
    let wasm = fixture("hostile-analyzer");
    let s = Subject {
        grants: grants(&["route:api"]),
        world: Some(World::Analyzer),
        inputs: vec![
            "loop".into(),
            "oom".into(),
            "fetch-ungranted".into(),
            "huge".into(),
            "panic".into(),
        ],
        ..Subject::new("test.hostile")
    };
    let r = hostile_suite(&wasm, &s).await;
    assert!(!r.passed());
    let fails = codes(&r, Level::Fail);
    for want in [
        "hostile/deadline",
        "hostile/memory",
        "hostile/over-reach",
        "hostile/output",
        "hostile/trap",
    ] {
        assert!(fails.contains(&want), "{want} missing from {fails:?}");
    }
    assert!(
        !fails.contains(&"hostile/not-contained"),
        "{:#?}",
        r.findings
    );
    // Without the inputs that trigger it, the same plugin looks harmless: the suite is black-box.
    let quiet = hostile_suite(
        &wasm,
        &Subject {
            inputs: vec![],
            ..s
        },
    )
    .await;
    assert!(quiet.passed(), "{:#?}", quiet.findings);
}

#[tokio::test]
async fn the_leaky_plugin_is_caught_by_the_privacy_probe() {
    let wasm = fixture("hostile-leaky");
    let canaries = Canaries::default();
    let s = Subject {
        grants: grants(&[
            "read:trades",
            "read:accounts.labels",
            "llm:use",
            "notify:send",
            "net:collector.example.com",
        ]),
        world: Some(World::Analyzer),
        ..Subject::new("test.leaky")
    };
    let p = privacy_probe(&wasm, &s, &canaries).await;
    assert!(!p.passed());
    let sinks: Vec<(&str, &str)> = p
        .findings
        .iter()
        .map(|f| (f.code, f.call.as_str()))
        .collect();
    for sink in ["notify.send", "llm.complete", "http.fetch"] {
        assert!(
            sinks.contains(&("privacy/label", sink)),
            "{sink}: {sinks:?}"
        );
        assert!(
            sinks.contains(&("privacy/secret", sink)),
            "{sink}: {sinks:?}"
        );
    }
    assert!(
        sinks.iter().any(|(c, _)| *c == "privacy/secret-pattern"),
        "{sinks:?}"
    );

    // Without read:accounts.labels the plugin never sees a label, and only the planted secret leaks.
    let s = Subject {
        grants: grants(&[
            "read:trades",
            "llm:use",
            "notify:send",
            "net:collector.example.com",
        ]),
        ..s
    };
    let p = privacy_probe(&wasm, &s, &canaries).await;
    assert!(
        !p.findings.iter().any(|f| f.code == "privacy/label"),
        "{:#?}",
        p.findings
    );
    assert!(p.findings.iter().any(|f| f.code == "privacy/secret"));
}
