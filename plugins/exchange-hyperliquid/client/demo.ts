// The demo build's stand-in for exchange.hyperliquid (gathered by web/src/demo/plugins.ts; never in the app build).
// The demo reaches no exchange: the accounts page's routes are answered by the demo handler.
import type { PluginDemo } from "../../../web/src/demo/plugins";

const demo: PluginDemo = {
  id: "exchange.hyperliquid",
  name: { zh: "Hyperliquid", en: "Hyperliquid" },
  description: { zh: "按钱包地址读取 Hyperliquid 持仓与历史，不需要私钥。", en: "Reads Hyperliquid positions and history by wallet address; no private key needed." },
  permissions: [{ permission: "net:api.hyperliquid.xyz", risk: "high" }, { permission: "secrets:sign:exchange", risk: "high" }, { permission: "ui:accounts.exchange", risk: "low" }],
  ui: ["accounts.exchange"],
  remote: [],
};

export default demo;
