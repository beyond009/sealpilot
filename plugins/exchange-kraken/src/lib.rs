//! `exchange.kraken`: Reads Kraken Futures: perpetual and fixed-maturity positions, stops, orders, fills and
//! funding. Read-only.
//!
//! The adapter is shared (`sealpilot-plugin-exchange-common`); this crate is its manifest: the hosts it may
//! reach and the signing grant. Requests are signed HMAC-SHA512 by the kernel vault with the base64-decoded
//! secret, which the plugin cannot read.

use sealpilot_plugin_exchange_common::exchange::Exchange;
use sealpilot_plugin_exchange_common::kernel::{self, Plugin};

/// The plugin, for an explicit plugin list (`KernelConfig::plugins`).
pub fn plugin() -> Box<dyn Plugin> {
    sealpilot_plugin_exchange_common::plugin(kernel::manifest!("plugin.toml"), Exchange::Kraken)
}

kernel::builtin!(plugin);

#[cfg(test)]
mod tests {
    sealpilot_plugin_exchange_common::kernel::assert_manifest!("plugin.toml");
}
