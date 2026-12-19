//! Kernel error kinds.
//!
//! Kernel calls return `anyhow::Result`, so plugin code can use `?` freely. Errors raised by the kernel itself
//! carry a [`KernelError`] that callers can recover with [`KernelError::of`].

use thiserror::Error;

/// The result type used across the kernel API.
pub type Result<T, E = anyhow::Error> = std::result::Result<T, E>;

/// Errors raised by the kernel.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KernelError {
    /// The plugin's manifest does not grant the permission. An audit entry has been written.
    #[error("permission denied: plugin {plugin} lacks {permission}")]
    PermissionDenied { plugin: String, permission: String },
    #[error("unknown plugin {0}")]
    UnknownPlugin(String),
    #[error("invalid manifest: {0}")]
    InvalidManifest(String),
    /// The effect scope was disposed; the effect was undone at once.
    #[error("the plugin scope is disposed")]
    Disposed,
    #[error("SQL rejected: {0}")]
    SqlRejected(String),
    #[error("egress refused: {0}")]
    EgressRefused(String),
    #[error("privacy filter refused the request: {0}")]
    PrivacyRefused(String),
    #[error("rate limited: {0}")]
    RateLimited(String),
    #[error("timed out: {0}")]
    Timeout(String),
    #[error("not available: {0}")]
    Unavailable(String),
    #[error("conflict: {0}")]
    Conflict(String),
    /// A configuration does not match the plugin's JSON Schema; one message per problem.
    #[error("invalid configuration: {}", .0.join("; "))]
    InvalidConfig(Vec<String>),
}

impl KernelError {
    /// The kernel error inside `err`, if there is one.
    pub fn of(err: &anyhow::Error) -> Option<&KernelError> {
        err.downcast_ref::<KernelError>()
    }

    /// True when `err` is a [`KernelError::PermissionDenied`].
    pub fn is_permission_denied(err: &anyhow::Error) -> bool {
        matches!(Self::of(err), Some(KernelError::PermissionDenied { .. }))
    }
}
