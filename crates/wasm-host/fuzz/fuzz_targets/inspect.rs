//! `inspect` must never panic, hang or accept something odd, whatever the bytes.
//!
//! cargo +nightly fuzz run inspect -- -max_total_time=60
//! Seed with the fixtures: cargo +nightly fuzz run inspect corpus ../tests/fixtures

#![no_main]

use libfuzzer_sys::fuzz_target;
use sealpilot_wasm_host::{inspect, inspect::IMPORT_ALLOWLIST, inspect::PACKAGE};

fuzz_target!(|data: &[u8]| {
    if let Ok(report) = inspect(data) {
        // Whatever passes must satisfy the allowlist and its world.
        for import in &report.imports {
            let short = import
                .strip_prefix(PACKAGE)
                .and_then(|r| r.strip_prefix('/'))
                .and_then(|r| r.split('@').next())
                .expect("accepted import outside the package");
            assert!(IMPORT_ALLOWLIST.contains(&short));
            assert!(report.world.imports().contains(&short));
        }
        assert_eq!(report.size, data.len());
    }
});
