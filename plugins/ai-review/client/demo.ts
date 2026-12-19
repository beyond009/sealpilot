// The demo build's stand-in for ai.review's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { NOW, TRIPS } from "../../../web/src/demo/data";

const demo: PluginDemo = {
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
