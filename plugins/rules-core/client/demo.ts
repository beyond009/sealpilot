// The demo build's stand-in for rules.core's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { RuleSettings } from "../../../web/src/api";
import type { PluginDemo } from "../../../web/src/demo/plugins";

const RULES = ["no_stop", "risk_cap", "open_risk", "add_loser", "long_hold", "crowded", "win_rush", "daily_limit", "loss_cap", "liquidation", "off_list"];

const demo: PluginDemo = {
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
