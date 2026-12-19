//! Every `notify.*` built-in plugin.
//!
//! Each plugin crate registers itself in `sealpilot_kernel::BUILTIN` (linkme) when it is linked. The app links
//! them all with one call to [`link`] and keeps `KernelConfig::include_builtin = true`. Alternatively, with
//! `include_builtin = false`, pass [`plugins`] in `KernelConfig::plugins`. Never both: a plugin registered
//! twice is rejected.

pub use sealpilot_plugin_notify_common as common;

/// The plugin constructors, in a stable order.
pub const CONSTRUCTORS: &[fn() -> Box<dyn sealpilot_plugin_notify_common::kernel::Plugin>] = &[
    sealpilot_plugin_notify_telegram::plugin,
    sealpilot_plugin_notify_discord::plugin,
    sealpilot_plugin_notify_wecom::plugin,
    sealpilot_plugin_notify_serverchan::plugin,
    sealpilot_plugin_notify_pushplus::plugin,
    sealpilot_plugin_notify_resend::plugin,
    sealpilot_plugin_notify_email::plugin,
    sealpilot_plugin_notify_webpush::plugin,
];

/// Every notify plugin, for `KernelConfig::plugins` (with `include_builtin = false`).
pub fn plugins() -> Vec<Box<dyn sealpilot_plugin_notify_common::kernel::Plugin>> {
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
