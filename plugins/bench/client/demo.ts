// The demo build's stand-in for sealpilot.bench's backend (gathered by web/src/demo/plugins.ts; never in the app
// build): made-up comparisons, the older trades compared, the last three days' still waiting.
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { NOW, TRIPS } from "../../../web/src/demo/data";

const DAY = 86_400_000;

function trade(account: number, key: string) {
  const t = TRIPS.find((x) => x.account_id === account && x.key === key);
  if (!t) return { state: "none", real: null };
  const real = t.net / Math.max(t.notional, 1);
  if (t.closed_ms > NOW - 3 * DAY) return { state: "waiting", real, ready_at: t.opened_ms + 3 * DAY + (t.closed_ms - t.opened_ms) };
  const control = -0.0011 + ((t.opened_ms / 60_000) % 7) * 0.0002;
  return { state: "done", real, control, beat: real > control, fee_side: 0.0004 };
}

const demo: PluginDemo = {
  id: "sealpilot.bench",
  name: { zh: "随机入场对照", en: "Random-entry benchmark" },
  description: {
    zh: "把每笔交易和它前后 3 天内同方向、同持仓时长的随机入场相比（OKX 公开 K 线），结果显示在验证期和交易页。",
    en: "Compares each trade with random entries within 3 days of it, same direction, held as long (public OKX candles). Shown on the trial and trades pages.",
  },
  permissions: [
    { permission: "read:trades", risk: "medium" },
    { permission: "net:www.okx.com", risk: "high" },
    { permission: "route:api", risk: "medium" },
    { permission: "ui:trade.panel", risk: "low" },
    { permission: "ui:trial.section", risk: "low" },
  ],
  ui: ["trade.panel", "trial.section"],
  remote: ["trade", "request", "status", "pass"],
  listen: ["trade.closed@1"],
  route(key, _q, b) {
    if (key === "POST /rpc/trade" || key === "POST /rpc/request") return trade(Number(b.account), String(b.key));
    if (key === "POST /rpc/status") return { compared: TRIPS.length, no_prices: 0, queued: 0 };
    if (key === "POST /rpc/pass") return { worked: 0 };
    return undefined;
  },
};

export default demo;
