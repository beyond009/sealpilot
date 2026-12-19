// The demo build's stand-in for ai.weekly's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { askAnswer } from "../../ai-all/client/demo-kit";

const demo: PluginDemo = {
  id: "ai.weekly",
  name: { zh: "AI 周复盘", en: "AI: weekly review" },
  description: { zh: "复盘过去 7 天，在选定的那天、日报时间发到你的通知渠道。", en: "Reviews the past 7 days and sends it to your channels on the day you choose, at the daily report time." },
  purpose: { zh: "撰写每周交易复盘", en: "Write the weekly trading review" },
  permissions: [{ permission: "read:trades", risk: "medium" }, { permission: "read:notes", risk: "medium" }, { permission: "read:alerts", risk: "medium" }, { permission: "llm:use", risk: "medium" }, { permission: "notify", risk: "medium" }, { permission: "route:api", risk: "low" }, { permission: "ui:settings.section", risk: "low" }],
  ui: ["settings.section"],
  remote: ["feature", "set_feature"],
  feature: "weekly_review",
  route(key) {
    return key === "POST /weekly" ? { title: "Week in review (demo)", text: askAnswer("week"), delivered: 0 } : undefined;
  },
};

export default demo;
