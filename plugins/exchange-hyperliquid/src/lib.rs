//! `exchange.hyperliquid`: Reads Hyperliquid positions and history by wallet address; no private key needed.
//!
//! The adapter is shared (`sealpilot-plugin-exchange-common`); this crate is its manifest: the hosts it may
//! reach and the signing grant.

use sealpilot_plugin_exchange_common::exchange::Exchange;
use sealpilot_plugin_exchange_common::kernel::{self, Plugin};

/// The plugin, for an explicit plugin list (`KernelConfig::plugins`).
pub fn plugin() -> Box<dyn Plugin> {
    sealpilot_plugin_exchange_common::plugin(
        kernel::manifest!("plugin.toml"),
        Exchange::Hyperliquid,
    )
}

kernel::builtin!(plugin);

#[cfg(test)]
mod tests {
    sealpilot_plugin_exchange_common::kernel::assert_manifest!("plugin.toml");
}
