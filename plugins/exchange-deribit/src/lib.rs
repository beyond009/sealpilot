//! `exchange.deribit`: Reads Deribit BTC and ETH perpetuals and futures (inverse and USDC-settled), and options
//! positions. Read-only.
//!
//! The adapter is shared (`sealpilot-plugin-exchange-common`); this crate is its manifest: the host it may reach
//! and the signing grant. Requests are signed one by one (`deri-hmac-sha256`); no access token is kept.

use sealpilot_plugin_exchange_common::exchange::Exchange;
use sealpilot_plugin_exchange_common::kernel::{self, Plugin};

/// The plugin, for an explicit plugin list (`KernelConfig::plugins`).
pub fn plugin() -> Box<dyn Plugin> {
    sealpilot_plugin_exchange_common::plugin(kernel::manifest!("plugin.toml"), Exchange::Deribit)
}

kernel::builtin!(plugin);

#[cfg(test)]
mod tests {
    sealpilot_plugin_exchange_common::kernel::assert_manifest!("plugin.toml");
}
