//! Typed errors for everything the host does with a plugin.

use std::time::Duration;

use crate::inspect::{InspectError, World};
use crate::PluginError;

/// Why a plugin operation failed.
///
/// [`HostError::is_failure`] tells which of these count against the plugin
/// (traps, limits, permission violations); the rest are either the plugin's
/// own ordinary error values or the caller's mistakes.
#[derive(Debug, Clone, thiserror::Error)]
pub enum HostError {
    #[error("plugin `{0}` is not loaded")]
    NotLoaded(String),
    #[error("plugin `{0}` is already loaded")]
    AlreadyLoaded(String),
    #[error("plugin `{id}` is disabled after {failures} failures; reset it to try again")]
    Disabled { id: String, failures: u32 },
    #[error("component rejected: {0}")]
    Rejected(#[from] InspectError),
    #[error("plugin targets world `{actual}`, but `{expected}` was expected")]
    WrongWorld { expected: World, actual: World },
    #[error("world `{world}` does not export `{export}`")]
    Unsupported { world: World, export: &'static str },
    #[error("route:{0} is not granted to this plugin")]
    RouteNotGranted(&'static str),
    #[error("bad plugin config: {0}")]
    Config(String),
    #[error("compile failed: {0}")]
    Compile(String),
    #[error("instantiation failed: {0}")]
    Instantiate(String),

    /// The call ran past its wall-clock deadline.
    #[error("deadline of {0:?} exceeded")]
    DeadlineExceeded(Duration),
    /// The guest tried to grow memory past its cap and then trapped.
    #[error("memory limit of {limit} bytes exceeded")]
    MemoryLimit { limit: usize },
    /// The guest called an import, or the host called an export, without
    /// the permission it needs.
    #[error("permission denied: `{needed}` is needed for {action}")]
    PermissionDenied { needed: String, action: String },
    /// A return value or HTTP body was over its cap.
    #[error("{what} is {size} bytes; the limit is {limit}")]
    OutputTooLarge {
        what: &'static str,
        size: usize,
        limit: usize,
    },
    /// The guest made more host calls of some kind than a call allows.
    #[error("budget exhausted: {0}")]
    Budget(String),
    /// Any other trap: `unreachable` (a guest panic), out-of-bounds access,
    /// stack overflow, a bad resource handle.
    #[error("plugin trapped: {0}")]
    Trap(String),
    /// The plugin returned an ordinary error value.
    #[error("plugin returned an error: {0}")]
    Plugin(PluginError),
    #[error("internal host error: {0}")]
    Internal(String),
}

impl HostError {
    /// Whether this error counts as a plugin failure for the auto-disable
    /// policy.
    pub fn is_failure(&self) -> bool {
        matches!(
            self,
            HostError::DeadlineExceeded(_)
                | HostError::MemoryLimit { .. }
                | HostError::PermissionDenied { .. }
                | HostError::OutputTooLarge { .. }
                | HostError::Budget(_)
                | HostError::Trap(_)
                | HostError::Instantiate(_)
        )
    }
}
