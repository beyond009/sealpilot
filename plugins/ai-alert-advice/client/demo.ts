// The demo build's stand-in for ai.alert-advice's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { PluginDemo } from "../../../web/src/demo/plugins";

const demo: PluginDemo = {
  id: "ai.alert-advice",
  name: { zh: "AI 违规提醒建议", en: "AI: alert advice" },
  description: { zh: "规则提醒发出后，再发一条针对当下情况的简短建议。提醒本身不会因此延迟。", en: "After a rule alert goes out, a short follow-up with advice for the situation. The alert itself is never held up." },
  purpose: { zh: "针对刚触发的规则提醒给出简短建议", en: "Give short advice on a rule alert that just went out" },
  permissions: [{ permission: "read:trades", risk: "medium" }, { permission: "read:alerts", risk: "medium" }, { permission: "write:alerts", risk: "medium" }, { permission: "llm:use", risk: "medium" }, { permission: "notify", risk: "medium" }, { permission: "route:api", risk: "low" }, { permission: "ui:settings.section", risk: "low" }],
  ui: ["settings.section"],
  remote: ["feature", "set_feature"],
  listen: ["rule.broken@1"],
  feature: "alert_advice",
};

export default demo;
