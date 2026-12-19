// The demo build's stand-in for exchange.okx (gathered by web/src/demo/plugins.ts; never in the app build).
// The demo reaches no exchange: the accounts page's routes are answered by the demo handler.
import type { PluginDemo } from "../../../web/src/demo/plugins";

const demo: PluginDemo = {
  id: "exchange.okx",
  name: { zh: "OKX", en: "OKX" },
  description: { zh: "读取 OKX 合约账户：持仓、止损、委托、历史成交，只读。", en: "Reads OKX derivatives accounts: positions, stops, orders and history. Read-only." },
  permissions: [{ permission: "net:www.okx.com", risk: "high" }, { permission: "net:ws.okx.com", risk: "high" }, { permission: "secrets:sign:exchange", risk: "high" }, { permission: "ui:accounts.exchange", risk: "low" }],
  ui: ["accounts.exchange"],
  remote: [],
};

export default demo;
