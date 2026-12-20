//! `exchange.bitget`: Reads Bitget USDT-M perpetual futures (classic and unified accounts). Read-only.
//!
//! The adapter is shared (`sealpilot-plugin-exchange-common`); this crate is its manifest: the hosts it may
//! reach and the signing grant. The key's passphrase is attached by the kernel.

use sealpilot_plugin_exchange_common::exchange::Exchange;
use sealpilot_plugin_exchange_common::kernel::{self, Plugin};

/// The plugin, for an explicit plugin list (`KernelConfig::plugins`).
pub fn plugin() -> Box<dyn Plugin> {
    sealpilot_plugin_exchange_common::plugin(kernel::manifest!("plugin.toml"), Exchange::Bitget)
}

kernel::builtin!(plugin);

#[cfg(test)]
mod tests {
    sealpilot_plugin_exchange_common::kernel::assert_manifest!("plugin.toml");
}
