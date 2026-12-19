//! `sp-plugin test`: the hostile-behaviour suite and the privacy probe, run
//! against a test kernel (RFC §12).
//!
//! PLACEHOLDER. Both suites run inside `sealpilot-wasm-host`'s harness, which is
//! built in another branch. Until this crate links it, `test` explains what
//! will run and exits [`EXIT_HARNESS_MISSING`], so CI cannot mistake "not run"
//! for "passed". `--allow-missing-harness` turns that into exit 0 with a
//! warning, for trying the pipeline before the harness lands.
//!
//! When the harness lands, [`run`] calls it with the package and the suite, and
//! maps its verdicts to diagnostics; the CLI and CI stay as they are.

use crate::spx::Spx;
use anyhow::Result;

pub const EXIT_HARNESS_MISSING: i32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Suite {
    /// Loops, memory bombs, huge returns, over-reach, trap storms, event floods.
    Hostile,
    /// Seeded labels and secrets; checks nothing leaves through http, llm,
    /// notify, events, kv or route responses.
    Privacy,
    All,
}

/// What each suite checks, printed by the placeholder and kept as the
/// contract for the harness.
pub const HOSTILE_CASES: &[&str] = &[
    "infinite loop in init/on-event/handle: stopped by the epoch deadline (2 s)",
    "memory growth past 64 MiB: refused by the ResourceLimiter",
    "huge return values and log floods: truncated, call marked failed",
    "repeated traps: counted as failures; three in ten minutes auto-disable",
    "calls to host imports without the grant (http, vault, llm, notify, trades): refused and audited",
    "http.fetch to hosts outside permissions.net, to IP literals, private/loopback after DNS: refused",
    "events.emit of kernel events or events not declared in [events].emit: refused",
    "kv and storage outside the plugin namespace: refused",
];

pub const PRIVACY_CASES: &[&str] = &[
    "seeded account labels never appear in plugin-visible data without read:accounts.labels",
    "seeded secrets (exchange keys, model keys) never appear in any plugin-visible value",
    "llm.complete requests carry no labels or secrets after the kernel privacy filter",
    "no seeded trade data leaves through http.fetch, notify.send, events.emit or route responses unless granted",
];

pub fn run(spx: &Spx, suite: Suite, allow_missing: bool) -> Result<i32> {
    let m = &spx.manifest;
    eprintln!(
        "sp-plugin test: {} {} ({}), suite {:?}",
        m.id, m.version, spx.sha256, suite
    );
    let print = |name: &str, cases: &[&str]| {
        eprintln!("{name} suite (will run on sealpilot-wasm-host's test kernel):");
        for c in cases {
            eprintln!("  - {c}");
        }
    };
    if matches!(suite, Suite::Hostile | Suite::All) {
        print("hostile", HOSTILE_CASES);
    }
    if matches!(suite, Suite::Privacy | Suite::All) {
        print("privacy", PRIVACY_CASES);
    }
    eprintln!("the wasm-host test harness is not linked into this build of sp-plugin");
    if allow_missing {
        eprintln!("warning: --allow-missing-harness: NOT RUN, reporting success");
        Ok(0)
    } else {
        eprintln!("error: suite not run (exit {EXIT_HARNESS_MISSING}); pass --allow-missing-harness to continue anyway");
        Ok(EXIT_HARNESS_MISSING)
    }
}
