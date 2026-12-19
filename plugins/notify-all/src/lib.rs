//! Every `notify.*` built-in plugin.
//!
//! Each plugin crate registers itself in `sealpilot_kernel::BUILTIN` (linkme) when it is linked. The app links
//! them all with one call to [`link`] and keeps `KernelConfig::include_builtin = true`. Alternatively, with
//! `include_builtin = false`, pass [`plugins`] in `KernelConfig::plugins`. Never both: a plugin registered
//! twice is rejected.

pub use notify_common as common;

/// The plugin constructors, in a stable order.
pub const CONSTRUCTORS: &[fn() -> Box<dyn notify_common::kernel::Plugin>] = &[
    notify_telegram::plugin,
    notify_discord::plugin,
    notify_wecom::plugin,
    notify_serverchan::plugin,
    notify_pushplus::plugin,
    notify_resend::plugin,
    notify_email::plugin,
    notify_webpush::plugin,
];

/// Every notify plugin, for `KernelConfig::plugins` (with `include_builtin = false`).
pub fn plugins() -> Vec<Box<dyn notify_common::kernel::Plugin>> {
    CONSTRUCTORS.iter().map(|c| c()).collect()
}

/// Makes sure the plugin crates are linked, so their `BUILTIN` entries exist. Call once at start-up.
pub fn link() -> usize {
    std::hint::black_box(CONSTRUCTORS).len()
}

/// The plugin ids.
pub const IDS: &[&str] = &[
    "notify.telegram",
    "notify.discord",
    "notify.wecom",
    "notify.serverchan",
    "notify.pushplus",
    "notify.resend",
    "notify.email",
    "notify.webpush",
];
