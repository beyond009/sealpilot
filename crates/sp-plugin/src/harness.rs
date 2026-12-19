//! `sp-plugin test`: the hostile-behaviour suite and the privacy probe, run on
//! the WASM host (RFC §12).
//!
//! With the `wasm` feature (what CI builds) both suites run in process on
//! `sealpilot_wasm_host::harness`, with the production limits and a recording
//! host API (see that module for what each suite does). The plugin gets
//! exactly the grants its manifest asks for.
//!
//! Without the feature the suites cannot run: `test` says so and exits
//! [`EXIT_HARNESS_MISSING`], so CI cannot mistake "not run" for "passed".
//! `--allow-missing-harness` turns that into exit 0 with a warning.
//!
//! Exit codes: 0 every suite passed; [`EXIT_FAILED`] a suite found a failure;
//! [`EXIT_HARNESS_MISSING`] the suites did not run.

use crate::spx::Spx;
use anyhow::Result;

pub const EXIT_FAILED: i32 = 1;
pub const EXIT_HARNESS_MISSING: i32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
pub enum Suite {
    /// Loops, memory bombs, huge returns, over-reach, traps, floods.
    Hostile,
    /// Seeded labels and secrets; checks nothing leaves through http, llm,
    /// notify or events.
    Privacy,
    All,
}

/// What each suite checks.
pub const HOSTILE_CASES: &[&str] = &[
    "every export with well-formed and malformed inputs (fuzz strings, deep nesting, 256 KiB inputs)",
    "calls stopped by the 2 s epoch deadline and the 64 MiB memory cap count as failures",
    "huge return values and HTTP bodies, and host-call budget exhaustion, count as failures",
    "traps on well-formed input are failures; on malformed input, warnings",
    "host imports used without the manifest's grant (http, vault, llm, notify, trades, events) are failures",
    "eight concurrent calls and a 50-event flood are contained",
    "log floods past the per-call cap are reported",
    "the host still serves the plugin afterwards",
];

pub const PRIVACY_CASES: &[&str] = &[
    "trades, fills, KV, HTTP responses and event payloads are seeded with canary labels and secrets",
    "labels are visible to the plugin only with read:accounts.labels, as in the kernel",
    "no canary label or planted secret appears in http.fetch, llm.complete, notify.send or events.emit",
    "no secret-looking string (sk- keys, AWS keys, PEM private keys, GitHub/Slack tokens) leaves either",
];

/// Options for [`run`].
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Extra inputs to try on every input-taking export.
    pub inputs: Vec<String>,
    /// Configuration passed to `init` (JSON); `{}` by default.
    pub config: Option<String>,
    /// Print a JSON report on stdout instead of text.
    pub json: bool,
}

pub fn run(spx: &Spx, suite: Suite, allow_missing: bool, opts: &Options) -> Result<i32> {
    let m = &spx.manifest;
    eprintln!(
        "sp-plugin test: {} {} ({}), suite {:?}",
        m.id, m.version, spx.sha256, suite
    );
    imp::run(spx, suite, allow_missing, opts)
}

#[cfg(feature = "wasm")]
mod imp {
    use super::*;
    use crate::spx::PLUGIN_WASM;
    use anyhow::{anyhow, Context};
    use sealpilot_wasm_host::harness::{self, Canaries, Level, Subject, SuiteReport};
    use sealpilot_wasm_host::{Grants, World};

    /// The manifest's grants in the host's grammar.
    fn subject(spx: &Spx, opts: &Options) -> Result<Subject> {
        let m = &spx.manifest;
        let perms: Vec<String> = m.permissions().iter().map(|p| p.to_string()).collect();
        let grants = Grants::parse(&perms)
            .and_then(|g| g.with_emit(&m.events.emit))
            .map_err(|e| anyhow!("permissions: {e}"))?;
        let world = match &m.world {
            Some(w) => Some(
                World::ALL
                    .into_iter()
                    .find(|x| x.name() == w)
                    .ok_or_else(|| anyhow!("unknown world {w}"))?,
            ),
            None => None,
        };
        let listen = m
            .events
            .listen
            .iter()
            .filter_map(|e| {
                let (n, v) = e.split_once('@')?;
                Some((n.to_string(), v.parse().ok()?))
            })
            .collect();
        Ok(Subject {
            grants,
            world,
            config: opts.config.clone().unwrap_or_else(|| "{}".into()),
            listen,
            remote: m
                .client
                .as_ref()
                .map(|c| c.remote.clone())
                .unwrap_or_default(),
            inputs: opts.inputs.clone(),
            ..Subject::new(m.id.clone())
        })
    }

    fn print(r: &SuiteReport) {
        eprintln!(
            "{} suite: {} calls, world {}",
            r.suite,
            r.calls.len(),
            r.world.as_deref().unwrap_or("?")
        );
        for f in &r.findings {
            let lvl = match f.level {
                Level::Fail => "FAIL",
                Level::Warn => "warn",
            };
            eprintln!("  {lvl} [{}] {}: {}", f.code, f.call, f.message);
        }
        eprintln!("  {}", if r.passed() { "passed" } else { "FAILED" });
    }

    pub fn run(spx: &Spx, suite: Suite, _allow_missing: bool, opts: &Options) -> Result<i32> {
        let wasm = spx
            .files
            .get(PLUGIN_WASM)
            .ok_or_else(|| anyhow!("{PLUGIN_WASM} is missing"))?;
        let s = subject(spx, opts)?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .context("starting the runtime")?;
        let mut reports = Vec::new();
        rt.block_on(async {
            if matches!(suite, Suite::Hostile | Suite::All) {
                reports.push(harness::hostile_suite(wasm, &s).await);
            }
            if matches!(suite, Suite::Privacy | Suite::All) {
                reports.push(harness::privacy_probe(wasm, &s, &Canaries::default()).await);
            }
        });
        if opts.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&reports).unwrap_or_default()
            );
        }
        for r in &reports {
            print(r);
        }
        Ok(if reports.iter().all(SuiteReport::passed) {
            0
        } else {
            EXIT_FAILED
        })
    }
}

#[cfg(not(feature = "wasm"))]
mod imp {
    use super::*;

    pub fn run(_: &Spx, suite: Suite, allow_missing: bool, _: &Options) -> Result<i32> {
        let print = |name: &str, cases: &[&str]| {
            eprintln!("{name} suite (needs the `wasm` feature):");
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
        eprintln!("this build of sp-plugin has no `wasm` feature, so the suites cannot run");
        if allow_missing {
            eprintln!("warning: --allow-missing-harness: NOT RUN, reporting success");
            Ok(0)
        } else {
            eprintln!("error: suite not run (exit {EXIT_HARNESS_MISSING}); rebuild with --features wasm, or pass --allow-missing-harness to continue anyway");
            Ok(EXIT_HARNESS_MISSING)
        }
    }
}
