// The demo build's stand-in for ai.chat's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { askAnswer } from "../../ai-all/client/demo-kit";


const demo: PluginDemo = {
  id: "ai.chat",
  name: { zh: "AI 问答", en: "AI: ask your history" },
  description: { zh: "在 AI 页面和自己的交易记录对话：AI 只读查询你的交易、成交、提醒和当前持仓。", en: "Chat with your own trading history on the AI page: the model can only read your trades, fills, alerts and open positions." },
  purpose: { zh: "回答你关于自己交易记录的问题", en: "Answer your questions about your own trading history" },
  permissions: [{ permission: "read:trades", risk: "medium" }, { permission: "read:notes", risk: "medium" }, { permission: "read:alerts", risk: "medium" }, { permission: "read:accounts", risk: "medium" }, { permission: "llm:use", risk: "medium" }, { permission: "route:api", risk: "low" }, { permission: "ui:ai.tab", risk: "low" }, { permission: "ui:settings.section", risk: "low" }],
  ui: ["ai.tab", "settings.section"],
  remote: ["feature", "set_feature"],
  feature: "ask",
  route(key, _q, b, env) {
    const q = String((b.messages as { content: string }[] | undefined)?.at(-1)?.content ?? "");
    if (key === "POST /ask/stream") {
      // The chat streams its lookups as NDJSON lines, then the answer.
      const answer = { text: askAnswer(q), tools_used: ["trade_stats", "list_trades"], usage: { input: 2100, output: 260 }, requests: 3, truncated: false };
      return env.ndjson([
        { type: "tool", name: "trade_stats", args: { group_by: "rule" } },
        { type: "tool", name: "trade_stats", args: { group_by: "month" } },
        { type: "tool", name: "list_trades", args: { sort: "net", limit: 10 } },
        { type: "answer", answer },
      ]);
    }
    if (key === "POST /ask") return { text: askAnswer(q), tools_used: ["dashboard", "trips"], usage: { input: 2100, output: 260 }, requests: 2, truncated: false };
    return undefined;
  },
};

export default demo;
