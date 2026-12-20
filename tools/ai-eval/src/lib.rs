//! A quality eval for SealPilot's AI features. See `docs/ai-eval.md`.
//!
//! A developer tool: it is not part of the release binary, and it never touches real data. Each case runs
//! the real feature code (prompt building, the tool loop, the privacy filter, the provider) against a
//! synthetic trader, through the kernel's test harness; deterministic checks and an LLM judge grade it, and
//! every real call is priced and booked against a hard budget.

pub mod cases;
pub mod checks;
pub mod cost;
pub mod creds;
pub mod fake_model;
pub mod harness;
pub mod judge;
pub mod report;
pub mod run;
pub mod world;
