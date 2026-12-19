// The demo build's stand-in for ai.review's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { NOW, TRIPS } from "../../../web/src/demo/data";

const demo: PluginDemo = {
  id: "ai.review",
  name: { zh: "AI 单笔复盘", en: "AI: trade review" },
  description: { zh: "在交易页点开一笔交易生成复盘：过程、违规、可以改进的地方。", en: "Review one closed trade from the trades page: what happened, the rules it broke, what to improve." },
  purpose: { zh: "复盘一笔已平仓的交易", en: "Review one closed trade" },
  permissions: [{ permission: "read:trades", risk: "medium" }, { permission: "read:notes", risk: "medium" }, { permission: "read:plans", risk: "medium" }, { permission: "llm:use", risk: "medium" }, { permission: "route:api", risk: "low" }, { permission: "ui:trade.panel", risk: "low" }, { permission: "ui:settings.section", risk: "low" }],
  ui: ["trade.panel", "settings.section"],
  remote: ["feature", "set_feature"],
  feature: "trade_review",
  route(key, q, b) {
    if (key !== "GET /review" && key !== "POST /review") return undefined;
    const t = key.startsWith("GET") ? TRIPS.find((x) => x.account_id === Number(q.get("account")) && x.key === q.get("key")) ?? TRIPS[0] : TRIPS.find((x) => x.account_id === Number(b.account) && x.key === b.key) ?? TRIPS[0];
    return {
      text:
        t.net < 0
          ? `**What happened.** ${t.dir === "long" ? "Long" : "Short"} ${t.base}, ${t.orders ?? 2} orders, closed at ${t.net.toFixed(2)}.\n\n**Rules.** ${t.rules.length ? t.rules.join(", ").replaceAll("_", " ") : "None broken"}.\n\n**Next time.** Decide the stop before the entry and do not add while the trade is under water.`
          : `**What happened.** ${t.dir === "long" ? "Long" : "Short"} ${t.base} closed at +${t.net.toFixed(2)}.\n\n**Keep.** Size stayed normal and the exit came at your planned level.`,
      model: "deepseek-chat (demo)",
      created_at: NOW - 3_600_000,
    };
  },
};

export default demo;
