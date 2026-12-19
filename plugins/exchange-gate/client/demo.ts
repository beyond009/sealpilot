// The demo build's stand-in for exchange.gate (gathered by web/src/demo/plugins.ts; never in the app build).
// The demo reaches no exchange: the accounts page's routes are answered by the demo handler.
import type { PluginDemo } from "../../../web/src/demo/plugins";

const demo: PluginDemo = {
  id: "exchange.gate",
  name: { zh: "Gate", en: "Gate" },
  description: { zh: "读取 Gate USDT 永续合约，只读。", en: "Reads Gate USDT perpetual futures. Read-only." },
  permissions: [{ permission: "net:api.gateio.ws", risk: "high" }, { permission: "net:fx-ws.gateio.ws", risk: "high" }, { permission: "secrets:sign:exchange", risk: "high" }, { permission: "ui:accounts.exchange", risk: "low" }],
  ui: ["accounts.exchange"],
  remote: [],
};

export default demo;
