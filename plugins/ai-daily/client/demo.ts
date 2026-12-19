// The demo build's stand-in for ai.daily's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { PluginDemo } from "../../../web/src/demo/plugins";

const demo: PluginDemo = {
  id: "ai.daily",
  name: { zh: "AI 日报点评", en: "AI: daily report note" },
  description: { zh: "在每日报告末尾加 2–3 句当天点评（每天一次请求）。", en: "Adds 2–3 sentences on the day to the end of the daily report (one request a day)." },
  purpose: { zh: "为每日报告写一段当天点评", en: "Write a note on the day for the daily report" },
  permissions: [{ permission: "read:trades", risk: "medium" }, { permission: "read:notes", risk: "medium" }, { permission: "read:alerts", risk: "medium" }, { permission: "llm:use", risk: "medium" }, { permission: "route:api", risk: "low" }, { permission: "ui:settings.section", risk: "low" }],
  ui: ["settings.section"],
  remote: ["feature", "set_feature"],
  feature: "daily_note",
};

export default demo;
