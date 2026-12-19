//! Shared parts of the `ai.*` and `llm.*` built-in plugins: the owner's history as the model sees it (read
//! through the kernel), the history tools, the prompts, the state-of-mind figures, the precedent matcher, the
//! rule coach's facts and checks, the ndjson chat stream, and the protocol providers.
//!
//! Nothing here reaches the app: data comes from `Ctx::trades`, `Ctx::journal`, `Ctx::accounts` and kernel
//! services, and model requests go through `Ctx::llm`.

pub mod chat;
pub mod coach;
pub mod mind;
pub mod precedent;
pub mod prompts;
pub mod provider;
pub mod tools;
pub mod web;

pub use tools::{Data, Note, Runner};

/// One day, ms.
pub const DAY: i64 = 86_400_000;
