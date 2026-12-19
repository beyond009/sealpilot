// The demo build's stand-in for exchange.hyperliquid (gathered by web/src/demo/plugins.ts; never in the app build). Its entry
// on the Plugins page comes from its plugin.toml; it has no routes of its own (the demo handler answers the accounts
// page, and the demo reaches no exchange).
import type { PluginDemo } from "../../../web/src/demo/plugins";

const demo: PluginDemo = {};

export default demo;
