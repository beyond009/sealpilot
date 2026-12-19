//! `sp-plugin`: scaffold, lint, build, pack, sign and verify SealPilot plugins,
//! and build the marketplace index (RFC 0001 §12).
//!
//! The library is what the CLI and the marketplace CI run; every check lives
//! here so it can be tested without a shell.

pub mod builder;
pub mod bundle;
pub mod diag;
pub mod diff;
pub mod entry;
pub mod harness;
pub mod index;
pub mod inspect;
pub mod license;
pub mod lint;
pub mod manifest;
pub mod scaffold;
pub mod sign;
pub mod spx;
pub mod sql;
pub mod verify;
