//! Every `llm.*` and `ai.*` built-in plugin, and `mcp.server`.
//!
//! Each plugin crate registers itself in `sealpilot_kernel::BUILTIN` (linkme) when it is linked. The app links
//! them all with one call to [`link`]. Test kernels with `include_builtin = false` pass [`plugins`] instead
//! (never both: a plugin registered twice is rejected).

use sealpilot_kernel::Plugin;

/// The plugin constructors, providers first.
pub const CONSTRUCTORS: &[fn() -> Box<dyn Plugin>] = &[
    sealpilot_plugin_llm_openai_compat::plugin,
    sealpilot_plugin_llm_anthropic::plugin,
    sealpilot_plugin_llm_gemini::plugin,
    sealpilot_plugin_ai_chat::plugin,
    sealpilot_plugin_ai_review::plugin,
    sealpilot_plugin_ai_daily::plugin,
    sealpilot_plugin_ai_weekly::plugin,
    sealpilot_plugin_ai_alert_advice::plugin,
    sealpilot_plugin_ai_coach::plugin,
    sealpilot_plugin_ai_precedent::plugin,
    sealpilot_plugin_ai_mind::plugin,
    sealpilot_plugin_mcp_server::plugin,
];

/// The plugin ids, in the order of [`CONSTRUCTORS`].
pub const IDS: &[&str] = &[
    "llm.openai-compat",
    "llm.anthropic",
    "llm.gemini",
    "ai.chat",
    "ai.review",
    "ai.daily",
    "ai.weekly",
    "ai.alert-advice",
    "ai.coach",
    "ai.precedent",
    "ai.mind",
    "mcp.server",
];

/// Every plugin here, for `KernelConfig::plugins` (with `include_builtin = false`).
pub fn plugins() -> Vec<Box<dyn Plugin>> {
    CONSTRUCTORS.iter().map(|c| c()).collect()
}

/// Makes sure the plugin crates are linked, so their `BUILTIN` entries exist. Call once at start-up.
pub fn link() -> usize {
    std::hint::black_box(CONSTRUCTORS).len()
}

#[cfg(test)]
mod tests {
    #[test]
    fn ids_match_manifests() {
        let ids: Vec<String> = super::plugins()
            .iter()
            .map(|p| p.manifest().id.clone())
            .collect();
        assert_eq!(ids, super::IDS);
    }
}
