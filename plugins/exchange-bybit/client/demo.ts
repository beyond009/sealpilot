// The demo build's stand-in for exchange.bybit (gathered by web/src/demo/plugins.ts; never in the app build).
// The demo reaches no exchange: the accounts page's routes are answered by the demo handler.
import type { PluginDemo } from "../../../web/src/demo/plugins";

const demo: PluginDemo = {
  id: "exchange.bybit",
  name: { zh: "Bybit", en: "Bybit" },
  description: { zh: "读取 Bybit 统一账户合约，只读。", en: "Reads Bybit unified-account derivatives. Read-only." },
  permissions: [{ permission: "net:api.bybit.com", risk: "high" }, { permission: "net:stream.bybit.com", risk: "high" }, { permission: "secrets:sign:exchange", risk: "high" }, { permission: "ui:accounts.exchange", risk: "low" }],
  ui: ["accounts.exchange"],
  remote: [],
};

export default demo;
