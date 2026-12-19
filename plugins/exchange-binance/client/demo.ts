// The demo build's stand-in for exchange.binance (gathered by web/src/demo/plugins.ts; never in the app build).
// The demo reaches no exchange: the accounts page's routes are answered by the demo handler.
import type { PluginDemo } from "../../../web/src/demo/plugins";

const demo: PluginDemo = {
  id: "exchange.binance",
  name: { zh: "Binance", en: "Binance" },
  description: { zh: "读取币安 U 本位合约与统一账户，只读；历史文件下载。", en: "Reads Binance USDⓈ-M futures and Portfolio Margin accounts, read-only, including history file downloads." },
  permissions: [{ permission: "net:api.binance.com", risk: "high" }, { permission: "net:papi.binance.com", risk: "high" }, { permission: "net:fapi.binance.com", risk: "high" }, { permission: "net:fstream.binance.com", risk: "high" }, { permission: "net:*.amazonaws.com", risk: "high" }, { permission: "secrets:sign:exchange", risk: "high" }, { permission: "ui:accounts.exchange", risk: "low" }],
  ui: ["accounts.exchange"],
  remote: [],
};

export default demo;
