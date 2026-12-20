//! Every `exchange.*` built-in plugin. Link them with [`link`] (they register in `BUILTIN`), or pass
//! [`plugins`] in `KernelConfig::plugins` with `include_builtin = false`; never both.

use sealpilot_plugin_exchange_common::kernel::Plugin;

pub use sealpilot_plugin_exchange_common as common;

/// The plugin constructors, in a stable order.
pub const CONSTRUCTORS: &[fn() -> Box<dyn Plugin>] = &[
    sealpilot_plugin_exchange_okx::plugin,
    sealpilot_plugin_exchange_binance::plugin,
    sealpilot_plugin_exchange_bybit::plugin,
    sealpilot_plugin_exchange_gate::plugin,
    sealpilot_plugin_exchange_hyperliquid::plugin,
    sealpilot_plugin_exchange_coinbase::plugin,
    sealpilot_plugin_exchange_kraken::plugin,
    sealpilot_plugin_exchange_tastytrade::plugin,
    sealpilot_plugin_exchange_bitget::plugin,
    sealpilot_plugin_exchange_deribit::plugin,
];

/// The plugin ids.
pub const IDS: &[&str] = &[
    "exchange.okx",
    "exchange.binance",
    "exchange.bybit",
    "exchange.gate",
    "exchange.hyperliquid",
    "exchange.coinbase",
    "exchange.kraken",
    "exchange.tastytrade",
    "exchange.bitget",
    "exchange.deribit",
];

pub fn plugins() -> Vec<Box<dyn Plugin>> {
    CONSTRUCTORS.iter().map(|c| c()).collect()
}

/// Makes sure the plugin crates are linked, so their `BUILTIN` entries exist. Call once at start-up.
pub fn link() -> usize {
    std::hint::black_box(CONSTRUCTORS).len()
}
