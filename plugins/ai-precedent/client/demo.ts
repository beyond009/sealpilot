// The demo build's stand-in for ai.precedent's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { DemoEnv, PluginDemo } from "../../../web/src/demo/plugins";

/** "Been here before": two made-up openings, one with a bad precedent, one fine. The quoted note, the tag and the
 * tip are in the page's language, as a reader's own notes and the model's answer would be. */
function demoPrecedents(env: DemoEnv) {
  const zh = env.lang() === "zh";
  const now = Date.now();
  const bad = {
    base: "SOL", dir: "long", opened_ms: now - 42 * 60_000, similar: 19, wins: 5, win_rate: 0.26, net: -684, avg: -36, base_win_rate: 0.52, base_avg: 4.1,
    conditions: [{ kind: "after_win", minutes: 6 }, { kind: "large", times: 1.8 }],
    examples: [], quote: zh ? "又追了，刚赚完就想再来一单" : "Chased again. Just banked a win and wanted one more.",
    top_tag: ["chase", 7], bad: true,
  };
  const fine = {
    base: "BTC", dir: "short", opened_ms: now - 26 * 3_600_000, similar: 24, wins: 14, win_rate: 0.58, net: 412, avg: 17, base_win_rate: 0.52, base_avg: 4.1,
    conditions: [], examples: [], quote: null, top_tag: null, bad: false,
  };
  return [
    { id: 2, ts: bad.opened_ms + 30_000, sent: true, result: bad, text: zh ? "…\n💡 先把仓位降回平时大小，止损放在单笔上限内。" : "…\n💡 Size back to your usual amount and keep the stop inside the per-trade limit." },
    { id: 1, ts: fine.opened_ms + 30_000, sent: false, result: fine, text: null },
  ];
}


const demo: PluginDemo = {
  feature: "precedent",
  route(key, _q, _b, env) {
    if (key === "GET /precedents") return { items: demoPrecedents(env) };
    if (key === "POST /preview") return { items: [demoPrecedents(env)[0]].map((x) => ({ ...x, id: undefined, sent: undefined })), open: 2 };
    return undefined;
  },
};

export default demo;
