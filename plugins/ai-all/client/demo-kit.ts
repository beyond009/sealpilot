// Demo answers shared by the AI plugins' demo.ts files (the demo build has no server and no model).
import { dashboard, TRIPS } from "../../../web/src/demo/data";

/** A canned answer from the made-up history, in the question's language. */
export function askAnswer(question: string) {
  const d = dashboard(TRIPS);
  const s = d.summary;
  const worst = d.rules.slice().sort((a, b) => a.net - b.net)[0];
  const rule = worst.rule.replace("_", " ");
  const btc = question.toLowerCase().includes("btc");
  if (/[\u4e00-\u9fff]/.test(question)) {
    return [
      `看全部 ${s.n} 笔已平仓交易：净盈亏 **${s.net.toFixed(0)}**，胜率 ${(s.win_rate * 100).toFixed(1)}%。`,
      "",
      `- 代价最大的违规是 **${rule}**：${worst.n} 笔，合计 ${worst.net.toFixed(0)}。`,
      `- 没有违规的交易赚了 **${d.clean.net.toFixed(0)}**；至少违规一次的交易亏了 **${d.broken.net.toFixed(0)}**。`,
      `- 最大的 10 笔亏损占了全部亏损的 ${(d.top_loss_share * 100).toFixed(0)}%。`,
      "",
      btc ? "单看 BTC，亏损单大多持仓超过 48 小时。到时限就平仓，能省下大部分亏损。" : "如果只改一个习惯：严格按单笔上限止损。光这一条就能让最差的那个月亏损减半。",
      "",
      "_这是演示页的固定回答；你自己的 SealPilot 会用你配置的模型和你的真实历史来回答。_",
    ].join("\n");
  }
  return [
    `Looking at all ${s.n} closed trades: net **${s.net.toFixed(0)}**, win rate ${(s.win_rate * 100).toFixed(1)}%.`,
    "",
    `- The costliest rule break is **${rule}**: ${worst.n} trades, ${worst.net.toFixed(0)} together.`,
    `- Trades that broke no rule made **${d.clean.net.toFixed(0)}**; the ones that broke at least one lost **${d.broken.net.toFixed(0)}**.`,
    `- Your 10 largest losses are ${(d.top_loss_share * 100).toFixed(0)}% of everything you lost.`,
    "",
    btc
      ? "On BTC specifically, the losing trades were mostly held past 48 hours. Closing at the time limit would have saved most of it."
      : "If you keep one habit, make it the hard stop at the per-trade limit: it alone would have cut the worst month in half.",
    "",
    "_This is a canned answer in the demo; your own SealPilot asks the model you configure, with your real history._",
  ].join("\n");
}
