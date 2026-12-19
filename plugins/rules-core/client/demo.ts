// The demo build's stand-in for rules.core's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { RuleSettings } from "../../../web/src/api";
import type { PluginDemo } from "../../../web/src/demo/plugins";

const RULES = ["no_stop", "risk_cap", "open_risk", "add_loser", "long_hold", "crowded", "win_rush", "daily_limit", "loss_cap", "liquidation", "off_list"];

const demo: PluginDemo = {
  id: "rules.core",
  name: { zh: "风控规则", en: "Risk rules" },
  description: {
    zh: "官方默认规则引擎：止损、单笔与总风险、浮亏加仓、持仓时长、同向仓位、品种列表、单日亏损、盈利后急于开仓、强平。规则页面也由它提供。",
    en: "The official default rules engine: stops, per-trade and total risk, adding to losers, hold time, crowding, the instrument list, the daily loss limit, re-entry after a win and liquidation. It also provides the Rules page.",
  },
  permissions: [
    { permission: "read:trades", risk: "medium" },
    { permission: "read:rules", risk: "medium" },
    { permission: "write:rules", risk: "high" },
    { permission: "route:api", risk: "medium" },
    { permission: "ui:nav.page", risk: "low" },
  ],
  ui: ["nav.page"],
  remote: ["settings", "save_settings", "engines"],
  listen: ["live.pass@1", "trade.closed@1", "account.event@1"],
  emit: ["rule.broken@1"],
  route(key, _q, b, env) {
    if (key === "POST /rpc/settings") return env.rules();
    if (key === "POST /rpc/save_settings") {
      env.setRules({ ...env.rules(), ...(b as Partial<RuleSettings>) });
      return env.rules();
    }
    if (key === "POST /rpc/engines") return { active: [{ name: "core", rules: RULES.map((id) => ({ id, name: id })) }], rules: RULES.map((id) => ({ id, name: id })) };
    return undefined;
  },
};

export default demo;
