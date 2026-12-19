//! Helpers shared by the integration tests. The recording `HostApi` lives in the library's `harness` module
//! (feature `harness`), so `sp-plugin test` runs the same code.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;

pub use sealpilot_wasm_host::harness::RecordingApi as Mock;
use sealpilot_wasm_host::{Call, Grants, PluginSpec, Reply, WasmHost};

pub fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{name}.wasm"));
    std::fs::read(&path)
        .unwrap_or_else(|e| panic!("{}: {e}; run scripts/build-wasm-plugins.sh", path.display()))
}

/// A host with test-friendly settings: no compile cache, no auto-disable.
pub fn host() -> (WasmHost, Arc<Mock>) {
    let mock = Arc::new(Mock::default());
    (
        sealpilot_wasm_host::harness::test_host(mock.clone()).unwrap(),
        mock,
    )
}

pub fn grants(perms: &[&str]) -> Grants {
    Grants::parse(perms).unwrap()
}

/// Loads the example analyzer and the hostile analyzer with useful grants.
pub async fn load_analyzers(host: &WasmHost, hostile: Grants) {
    host.load(
        PluginSpec::new("acme.stats").grants(grants(&["read:trades", "route:api"])),
        fixture("acme-stats"),
    )
    .await
    .unwrap();
    host.load(
        PluginSpec::new("test.hostile").grants(hostile),
        fixture("hostile-analyzer"),
    )
    .await
    .unwrap();
}

pub async fn analyze(
    host: &WasmHost,
    id: &str,
    input: &str,
) -> Result<String, sealpilot_wasm_host::HostError> {
    match host.run(id, Call::Analyze(input.into())).await? {
        Reply::Text(s) => Ok(s),
        other => panic!("unexpected reply {other:?}"),
    }
}

/// The host is still healthy: a good plugin and the hostile plugin's
/// harmless command both work.
pub async fn assert_healthy(host: &WasmHost) {
    let stats = analyze(host, "acme.stats", "{}")
        .await
        .expect("good plugin works");
    let v: serde_json::Value = serde_json::from_str(&stats).unwrap();
    assert_eq!(v["total"]["trades"], 4);
    assert_eq!(analyze(host, "test.hostile", "ok").await.unwrap(), "ok");
}
