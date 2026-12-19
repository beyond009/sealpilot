// The demo build's stand-in for ai.coach's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { PluginDemo } from "../../../web/src/demo/plugins";

const demo: PluginDemo = {
  feature: "rule_coach",
  route(key, _q, b, env) {
    if (key === "POST /apply") {
      // Saved like the plugin does: only the picked fields change.
      const cur = env.rules();
      const next = { ...cur, enabled: { ...cur.enabled } } as Record<string, unknown> & { enabled: Record<string, boolean> };
      for (const c of (b.changes as { field: string; to: unknown }[]) ?? []) {
        if (c.field.startsWith("enabled.")) next.enabled[c.field.slice(8)] = c.to as boolean;
        else next[c.field] = c.to;
      }
      env.setRules(next as unknown as typeof cur);
      return { ok: true };
    }
    if (key !== "POST /suggest") return undefined;
    const zh = (b as { lang?: string }).lang === "zh";
    const revised = !!(b as { instruction?: string }).instruction;
    return {
      summary: zh
        ? "最大的问题集中在少数几笔大亏和盈利后很快再开仓：最差 10% 的亏损单占了全部亏损的四成多，盈利后 15 分钟内开的单胜率明显更低。"
        : "Most of the damage comes from a few large losses and quick re-entries after wins: the worst 10% of losing trades make over 40% of all losses, and trades opened within 15 minutes of a win do clearly worse.",
      changes: [
        { field: "max_loss_usd", from: 50, to: revised ? 90 : 75, reason: zh ? "亏损单的第 75 百分位约 72 USD，上限放在 75 能卡住尾部大亏。" : "The 75th percentile of losing trades is about 72 USD; 75 catches the large tail." },
        { field: "daily_loss_limit_usd", from: 150, to: 200, reason: zh ? "亏损日中位数 96 USD、最差 410 USD；200 约为单笔上限的 2.5 倍。" : "Median losing day 96 USD, worst 410 USD; 200 is about 2.5× the per-trade cap." },
        { field: "cooldown_after_win_min", from: 30, to: 45, reason: zh ? "盈利后 15–30 分钟内开的单净亏 −320 USD，胜率 31%。" : "Trades opened 15–30 min after a win lost 320 USD net at a 31% win rate." },
        { field: "enabled.off_list", from: false, to: true, reason: zh ? "BTC、ETH 之外的品种 28 笔合计 −540 USD。" : "Instruments other than BTC and ETH: 28 trades, −540 USD in total." },
        { field: "watchlist", from: [], to: ["BTC", "ETH"], reason: zh ? "BTC 和 ETH 贡献了全部盈利。" : "BTC and ETH carry all of the profit." },
      ],
      rejected: [],
      trades: 60,
      model: "deepseek-chat (demo)",
      created_at: Date.now(),
    };
  },
};

export default demo;
