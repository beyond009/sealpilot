//! `exchange.tastytrade`: Reads a tastytrade brokerage account: stock and ETF positions, stops, orders, trades and
//! history. Read-only (Beta).
//!
//! The adapter is shared (`sealpilot-plugin-exchange-common`); this crate is its manifest: the hosts it may
//! reach and the secret grant. Requests carry an OAuth access token that the kernel mints from the account's
//! refresh token and client secret (`SecretPlacement::OAuth2Bearer`); the plugin cannot read any of them. Only
//! grants that cannot trade are accepted (`sealpilot_exchange::tastytrade`).

use sealpilot_plugin_exchange_common::exchange::Exchange;
use sealpilot_plugin_exchange_common::kernel::{self, Plugin};

/// The plugin, for an explicit plugin list (`KernelConfig::plugins`).
pub fn plugin() -> Box<dyn Plugin> {
    sealpilot_plugin_exchange_common::plugin(kernel::manifest!("plugin.toml"), Exchange::Tastytrade)
}

kernel::builtin!(plugin);

#[cfg(test)]
mod tests {
    sealpilot_plugin_exchange_common::kernel::assert_manifest!("plugin.toml");
}
