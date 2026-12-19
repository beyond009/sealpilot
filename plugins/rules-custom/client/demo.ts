// The demo build's stand-in for rules.custom (its card calls the app's /custom-rules routes, which the demo answers).
import type { PluginDemo } from "../../../web/src/demo/plugins";

const demo: PluginDemo = {
  id: "rules.custom",
  name: { zh: "自定义规则", en: "Custom rules" },
  description: {
    zh: "你用 JavaScript 自己写的规则（可以让任何 AI 来写），在沙箱里随每次检查运行，只能读数据、发提醒。AI 定制规则（ai.coach）给出的阈值建议也由你确认后写入规则。",
    en: "Rules you write in JavaScript (any AI can write them), run in a sandbox on every check; they can only read data and raise alerts. The AI rule coach's (ai.coach) threshold proposals are written to your rules only after you confirm them.",
  },
  permissions: [
    { permission: "read:trades", risk: "medium" },
    { permission: "read:rules", risk: "medium" },
    { permission: "read:accounts", risk: "medium" },
    { permission: "read:accounts.labels", risk: "high" },
    { permission: "route:api", risk: "medium" },
    { permission: "ui:settings.section", risk: "low" },
  ],
  ui: ["settings.section"],
  remote: ["rules"],
  listen: ["live.pass@1"],
  emit: ["rule.broken@1"],
  route(key) {
    if (key === "POST /rpc/rules") return [{ id: 1, name: "No new trades on weekends" }];
    return undefined;
  },
};

export default demo;
