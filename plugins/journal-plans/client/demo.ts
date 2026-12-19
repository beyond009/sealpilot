// The demo build's stand-in for journal.plans's routes (gathered by web/src/demo/plugins.ts; never in the app build).
// The made-up plan moved here from web/src/demo/handler.ts unchanged.
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { TRIPS } from "../../../web/src/demo/data";
import type { PositionPlan } from "../../../web/src/journal-core";

// A plan on one recent made-up trade, as if written while it was open.
let plans: PositionPlan[] = TRIPS.slice(0, 12)
  .filter((t) => t.rules.length === 0)
  .slice(0, 1)
  .map((t) => ({
    account_id: t.account_id,
    inst: t.inst,
    base: t.base,
    dir: t.dir,
    opened_ms: t.opened_ms,
    reason: "Range low held twice on the 15m; funding flat. Wrong if it closes back under the range.",
    stop: Number((t.dir === "long" ? t.entry_px * 0.99 : t.entry_px * 1.01).toPrecision(6)),
    target: Number((t.dir === "long" ? t.entry_px * 1.02 : t.entry_px * 0.98).toPrecision(6)),
    updated_at: t.opened_ms + 60_000,
  }));

const demo: PluginDemo = {
  id: "journal.plans",
  name: { zh: "持仓计划", en: "Position plans" },
  description: {
    zh: "持仓期间写下计划：为什么进、止损在哪、目标在哪。平仓后在交易笔记里对照，计划止损也用于 R。",
    en: "The plan for an open position: why in, where the stop and the target are. Read back next to the closed trade's notes; its stop also gives the result in R.",
  },
  permissions: [
    { permission: "read:accounts", risk: "medium" },
    { permission: "read:plans", risk: "medium" },
    { permission: "write:plans", risk: "medium" },
    { permission: "route:api", risk: "low" },
    { permission: "ui:live.position", risk: "low" },
  ],
  ui: ["live.position"],
  remote: [],
  emit: ["plan.saved@1"],
  route(key, _q, b) {
    if (key === "GET /plans") return plans;
    if (key === "PUT /plans") {
      const p = b as unknown as PositionPlan;
      const same = (x: PositionPlan) => x.account_id === p.account_id && x.base === p.base && x.dir === p.dir && x.opened_ms === p.opened_ms;
      const empty = !p.reason?.trim() && !p.stop && !p.target;
      plans = empty ? plans.filter((x) => !same(x)) : [{ ...p, updated_at: Date.now() }, ...plans.filter((x) => !same(x))];
      return empty ? null : p;
    }
    return undefined;
  },
};

export default demo;
