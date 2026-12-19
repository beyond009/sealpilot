// The demo build's stand-in for sealpilot.trial's backend (gathered by web/src/demo/plugins.ts; never in the app
// build): a period that started 30 days before NOW, scored from the made-up trades the way the server does it
// (counted trades, broken rules, profit factor, taker share).
import type { RuleSettings } from "../../../web/src/api";
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { NOW, TRIPS } from "../../../web/src/demo/data";

const DAY = 86_400_000;
const METRIC_RULES = ["loss_cap", "long_hold", "add_loser", "daily_limit", "win_rush"];

export function demoTrial(rules: RuleSettings) {
  const settings = {
    stop_grace_min: 5,
    min_profit_factor: 1.3,
    max_taker_share: 0.5,
    min_trades: 30,
    equity_floor_usd: null,
  };
  const trial = { id: 1, accounts: [], start_ms: NOW - 30 * DAY, end_ms: NOW + 60 * DAY, target_trades: 100, settings, status: "active", created_at: NOW - 30 * DAY, ended_at: null };
  const trips = TRIPS.filter((t) => !t.carried && t.opened_ms >= trial.start_ms)
    .sort((a, b) => a.opened_ms - b.opened_ms)
    .slice(0, trial.target_trades)
    .map((t) => ({ ...t, rules: t.rules.filter((r) => METRIC_RULES.includes(r)) }));
  const violations = trips
    .flatMap((t) => t.rules.map((rule) => ({ rule, account: t.account_id, key: t.key, inst: t.inst, base: t.base, dir: t.dir, opened_ms: t.opened_ms, closed_ms: t.closed_ms, net: t.net, count: rule === "add_loser" ? Math.max(1, t.adds_loser ?? 1) : 1 })))
    .sort((a, b) => b.opened_ms - a.opened_ms);
  const n = trips.length;
  // Stops: every eighth position got its stop late.
  const late = trips.filter((_, i) => i % 8 === 3);
  for (const t of late) violations.push({ rule: "stop_cover", account: t.account_id, key: t.key, inst: t.inst, base: t.base, dir: t.dir, opened_ms: t.opened_ms, closed_ms: t.closed_ms, net: t.net, count: 1 });
  violations.sort((a, b) => b.opened_ms - a.opened_ms);
  const count = (id: string) => violations.filter((v) => v.rule === id).reduce((s, v) => s + v.count, 0);
  const won = trips.filter((t) => t.net > 0).reduce((s, t) => s + t.net, 0);
  const lost = -trips.filter((t) => t.net < 0).reduce((s, t) => s + t.net, 0);
  const withFacts = trips.filter((t) => t.taker_share !== null);
  const value = withFacts.reduce((s, t) => s + t.notional, 0);
  const taker = value > 0 ? withFacts.reduce((s, t) => s + (t.taker_share ?? 0) * t.notional, 0) / value : null;
  const pf = lost > 0 ? won / lost : null;
  // Random entries: made-up, every trade older than three days compared.
  const compared = trips.filter((t) => t.closed_ms < NOW - 3 * DAY);
  const real = compared.map((t) => t.net / Math.max(t.notional, 1));
  const benchmark = {
    trades: compared.length,
    pending: n - compared.length,
    no_prices: 0,
    real_mean: real.reduce((a, b) => a + b, 0) / Math.max(real.length, 1),
    control_mean: -0.0011,
    beat_share: real.filter((r) => r > -0.0011).length / Math.max(real.length, 1),
    fee_side: 0.0004,
  };
  const metrics = [
    { id: "stop_cover", kind: "execution", value: n ? (n - late.length) / n : null, target: 1, sample: n, status: n === 0 ? "not_measured" : late.length ? "missed" : "ok" },
    ...METRIC_RULES.map((id) => ({ id, kind: "execution", value: count(id), target: 0, sample: n, status: count(id) ? "missed" : "ok" })),
    { id: "profit_factor", kind: "result", value: pf, target: 1.3, sample: n, status: n < 30 ? "insufficient" : pf === null || pf >= 1.3 ? "ok" : "missed" },
    { id: "random_entry", kind: "result", value: benchmark.real_mean - benchmark.control_mean, target: 0, sample: benchmark.trades, status: benchmark.trades < 30 ? "insufficient" : benchmark.real_mean > benchmark.control_mean ? "ok" : "missed" },
    { id: "taker_share", kind: "result", value: taker, target: 0.5, sample: withFacts.length, status: taker === null ? "not_measured" : taker < 0.5 ? "ok" : "missed" },
  ];
  const card = {
    trades: n,
    target_trades: trial.target_trades,
    start_ms: trial.start_ms,
    end_ms: trial.end_ms,
    now: NOW,
    finished: false,
    ended_by: null,
    net: trips.reduce((s, t) => s + t.net, 0),
    wins: trips.filter((t) => t.net > 0).length,
    metrics,
    violations,
    no_fill_details: n - withFacts.length,
    verdict: null,
    benchmark,
    thresholds: {
      max_loss_usd: rules.max_loss_usd,
      max_hold_hours: rules.max_hold_hours,
      daily_loss_limit_usd: rules.daily_loss_limit_usd,
      cooldown_after_win_min: rules.cooldown_after_win_min,
      tz_offset_min: rules.tz_offset_min,
      tz_name: rules.tz_name,
      changed_at: null,
    },
  };
  return { active: { trial, card, trips }, past: [], defaults: settings };
}

const demo: PluginDemo = {
  id: "sealpilot.trial",
  name: { zh: "验证期", en: "Trial period" },
  description: {
    zh: "设定一段验证期：记分卡看规则守住没有、有没有优势；止损是否按时、权益下限提醒、每日报告里的一行。",
    en: "A trial period: a scorecard of the rules kept and the edge shown, stop timing, an equity-floor alert and a line in the daily report.",
  },
  permissions: [
    { permission: "read:trades", risk: "medium" },
    { permission: "read:rules", risk: "medium" },
    { permission: "read:alerts", risk: "medium" },
    { permission: "read:accounts", risk: "medium" },
    { permission: "route:api", risk: "medium" },
    { permission: "ui:nav.page", risk: "low" },
  ],
  ui: ["nav.page"],
  remote: [],
  listen: ["live.pass@1", "rule.broken@1", "trade.closed@1", "account.event@1"],
  emit: ["rule.broken@1"],
  route(key, _q, _b, env) {
    if (key === "GET /trial") return demoTrial(env.rules());
    if (key.startsWith("GET /trial/")) return demoTrial(env.rules()).active;
    if (key.startsWith("POST /trial") || key.startsWith("PUT /trial") || key.startsWith("DELETE /trial")) env.refuse();
    return undefined;
  },
};

export default demo;
