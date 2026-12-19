// The demo build's stand-in for ai.precedent's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { PluginDemo } from "../../../web/src/demo/plugins";

/** "Been here before": two made-up openings, one with a bad precedent, one fine. */
function demoPrecedents() {
  const now = Date.now();
  const bad = {
    base: "SOL", dir: "long", opened_ms: now - 42 * 60_000, similar: 19, wins: 5, win_rate: 0.26, net: -684, avg: -36, base_win_rate: 0.52, base_avg: 4.1,
    conditions: [{ kind: "after_win", minutes: 6 }, { kind: "large", times: 1.8 }],
    examples: [], quote: "又追了，刚赚完就想再来一单", top_tag: ["追单", 7], bad: true,
  };
  const fine = {
    base: "BTC", dir: "short", opened_ms: now - 26 * 3_600_000, similar: 24, wins: 14, win_rate: 0.58, net: 412, avg: 17, base_win_rate: 0.52, base_avg: 4.1,
    conditions: [], examples: [], quote: null, top_tag: null, bad: false,
  };
  return [
    { id: 2, ts: bad.opened_ms + 30_000, sent: true, result: bad, text: "…\n💡 先把仓位降回平时大小，止损放在单笔上限内。" },
    { id: 1, ts: fine.opened_ms + 30_000, sent: false, result: fine, text: null },
  ];
}


const demo: PluginDemo = {
  feature: "precedent",
  route(key) {
    if (key === "GET /precedents") return { items: demoPrecedents() };
    if (key === "POST /preview") return { items: [demoPrecedents()[0]].map((x) => ({ ...x, id: undefined, sent: undefined })), open: 2 };
    return undefined;
  },
};

export default demo;
