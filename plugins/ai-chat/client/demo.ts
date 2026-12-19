// The demo build's stand-in for ai.chat's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { dashboard, TRIPS } from "../../../web/src/demo/data";
import { askAnswer } from "../../ai-all/client/demo-kit";

const ZH = /[\u4e00-\u9fff]/;
const RULE_ZH: Record<string, string> = {
  loss_cap: "单笔亏损上限",
  long_hold: "持仓超时",
  add_loser: "亏损加仓",
  crowded: "同向仓位过多",
  win_rush: "盈利后冲动",
  daily_limit: "单日亏损上限",
  liquidation: "接近强平",
  off_list: "非清单品种",
};
const fmt = (n: number) => (n < 0 ? "−" : "") + Math.abs(Math.round(n)).toLocaleString("en-US");

/** A longer made-up answer, in the question's language: a table, a worked figure in a code block and a quote. */
function richAnswer(q: string): { text: string; rules: number; months: number } {
  const d = dashboard(TRIPS);
  const s = d.summary;
  const rules = d.rules.filter((r) => r.n > 0).sort((a, b) => a.net - b.net);
  const lost = rules.filter((r) => r.net < 0).reduce((t, r) => t + r.net, 0) || -1;
  const top = rules.slice(0, 4);
  const avgWin = s.avg_win;
  const avgLoss = Math.abs(s.avg_loss);
  const exp = s.win_rate * avgWin - (1 - s.win_rate) * avgLoss;
  const zh = ZH.test(q);
  const row = (r: { rule: string; n: number; net: number }) =>
    `| ${zh ? RULE_ZH[r.rule] ?? r.rule : r.rule.replace("_", " ")} | ${r.n} | ${fmt(r.net)} | ${r.net < 0 ? Math.round((r.net / lost) * 100) + "%" : "—"} |`;
  const code = [
    "```",
    zh ? `期望值 = 胜率 × 平均盈利 − (1 − 胜率) × 平均亏损` : `expectancy = win rate × avg win − (1 − win rate) × avg loss`,
    `       = ${s.win_rate.toFixed(3)} × ${avgWin.toFixed(0)} − ${(1 - s.win_rate).toFixed(3)} × ${avgLoss.toFixed(0)}`,
    `       = ${exp.toFixed(1)} USD ${zh ? "/ 笔" : "per trade"}`,
    "```",
  ];
  const text = zh
    ? [
        `看了全部 **${s.n}** 笔已平仓交易：净盈亏 **${fmt(s.net)} USD**，胜率 ${(s.win_rate * 100).toFixed(1)}%。亏损主要集中在少数几条规则上。`,
        "",
        "### 违规代价最大的规则",
        "",
        "| 规则 | 笔数 | 净盈亏 (USD) | 占违规亏损 |",
        "|---|--:|--:|--:|",
        ...top.map(row),
        "",
        `没有违规的交易合计赚了 **${fmt(d.clean.net)}**，至少违规一次的交易亏了 **${fmt(d.broken.net)}**。`,
        "",
        "### 每笔的期望值",
        "",
        ...code,
        "",
        "> 如果只改一个习惯：到了单笔上限就止损，不加仓、不等回本。",
        "",
        "1. 把 `单笔亏损上限` 设成硬止损，开仓时就挂好。",
        "2. 持仓超过 48 小时先减半，再决定是否继续拿。",
        "3. 每周回看一次这张表，看违规笔数有没有下降。",
        "",
        "_这是演示页的固定回答；你自己的 SealPilot 会用你配置的模型和你的真实历史来回答。_",
      ].join("\n")
    : [
        `I looked at all **${s.n}** closed trades: net **${fmt(s.net)} USD**, win rate ${(s.win_rate * 100).toFixed(1)}%. Most of the damage comes from a few rules.`,
        "",
        "### Rule breaks that cost the most",
        "",
        "| Rule | Trades | Net (USD) | Share of rule losses |",
        "|---|--:|--:|--:|",
        ...top.map(row),
        "",
        `Trades that broke no rule made **${fmt(d.clean.net)}**; the ones that broke at least one lost **${fmt(d.broken.net)}**.`,
        "",
        "### Expectancy per trade",
        "",
        ...code,
        "",
        "> If you change one habit: take the stop at the per-trade limit. No adding, no waiting to get back to even.",
        "",
        "1. Make the `loss cap` a hard stop, placed when you open.",
        "2. Past 48 hours, halve the position before deciding to hold on.",
        "3. Look at this table once a week and check the number of breaks goes down.",
        "",
        "_This is a canned answer in the demo; your own SealPilot asks the model you configure, with your real history._",
      ].join("\n");
  return { text, rules: rules.length, months: d.monthly.length };
}

/** The answer in pieces of a few characters, as a model streams it. */
const pieces = (text: string) => text.match(/[\s\S]{1,6}/g) ?? [];

const demo: PluginDemo = {
  feature: "ask",
  route(key, _q, b, env) {
    const q = String((b.messages as { content: string }[] | undefined)?.at(-1)?.content ?? "");
    if (key === "POST /ask/stream") {
      // The chat streams its lookups as NDJSON lines (each, and how many rows it found), then the answer.
      const { text, rules, months } = richAnswer(q);
      const answer = { text, tools_used: ["trade_stats", "trade_stats", "list_trades"], usage: { input: 2100, output: 420 }, requests: 4, truncated: false };
      const lines: unknown[] = [
        { type: "tool", name: "trade_stats", args: { group_by: "rule" } },
        { type: "tool_done", name: "trade_stats", count: rules },
        { type: "tool", name: "trade_stats", args: { group_by: "month" } },
        { type: "tool_done", name: "trade_stats", count: months },
        { type: "tool", name: "list_trades", args: { sort: "net", limit: 10 } },
        { type: "tool_done", name: "list_trades", count: 10 },
      ];
      const gaps = [500, 650, 250, 600, 250, 700];
      for (const p of pieces(text)) {
        lines.push({ type: "delta", text: p });
        gaps.push(lines.length === 7 ? 600 : 28);
      }
      lines.push({ type: "answer", answer });
      gaps.push(80);
      return env.ndjson(lines, gaps);
    }
    if (key === "POST /ask") return { text: askAnswer(q), tools_used: ["dashboard", "trips"], usage: { input: 2100, output: 260 }, requests: 2, truncated: false };
    return undefined;
  },
};

export default demo;
