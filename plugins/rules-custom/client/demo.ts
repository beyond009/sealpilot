// The demo build's stand-in for rules.custom's routes (gathered by web/src/demo/plugins.ts; never in the app build).
// Changes to the rules live until the page reloads.
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { NOW } from "../../../web/src/demo/data";
import spec from "../../../docs/custom-rules.md?raw";

type Rule = {
  id: number;
  name: string;
  source: string;
  enabled: boolean;
  last_error: string | null;
  last_run_at: number | null;
  failures: number;
  updated_at: number;
};

let customRules: Rule[] = [
  {
    id: 1,
    name: "No new trades on weekends",
    source: `// Alert when a position is opened on Saturday or Sunday (local time).\nexport default {\n  name: "No new trades on weekends",\n  description: "Weekend liquidity is thin; I lose more there.",\n  check(ctx) {\n    for (const p of ctx.positions) {\n      const day = new Date(p.openedAt + ctx.tzOffsetMin * 60000).getUTCDay();\n      if (day === 0 || day === 6) ctx.alert(\`\${p.base} opened on a weekend\`, { key: \`weekend:\${p.account}:\${p.symbol}:\${p.openedAt}\` });\n    }\n  },\n};\n`,
    enabled: true,
    last_error: null as string | null,
    last_run_at: NOW - 60_000,
    failures: 0,
    updated_at: NOW - 9 * 86_400_000,
  },
  {
    id: 2,
    name: "Stop moved further away",
    source: `export default {\n  name: "Stop moved further away",\n  check(ctx) {\n    for (const p of ctx.positions) {\n      const before = ctx.state[p.symbol];\n      if (before !== undefined && p.stopLoss > before) ctx.alert(p.base + ": stop moved away", { key: \`away:\${p.symbol}:\${p.openedAt}\` });\n      ctx.state[p.symbol] = p.stopLoss;\n    }\n  },\n};\n`,
    enabled: false,
    last_error: "cannot read property 'toFixed' of null (at check (rule.js:5:31))",
    last_run_at: NOW - 3 * 86_400_000,
    failures: 3,
    updated_at: NOW - 3 * 86_400_000,
  },
];

const nameOf = (source: string) => /name:\s*["'`]([^"'`]+)["'`]/.exec(source)?.[1] ?? "New rule";

const demo: PluginDemo = {
  route(key, _q, b) {
    if (key === "POST /rpc/rules") return customRules.filter((r) => r.enabled).map((r) => ({ id: r.id, name: r.name }));
    if (key === "GET /rules") return customRules;
    if (key === "GET /spec") return spec;
    if (key === "POST /test")
      return {
        name: nameOf(String(b.source ?? "")),
        description: "Weekend liquidity is thin; I lose more there.",
        now: [],
        now_logs: [],
        now_error: null,
        days: Number(b.days ?? 90),
        runs: 2160,
        trades: 118,
        total_alerts: 14,
        alerts: [
          { ts: NOW - 6 * 86_400_000, text: "ETH opened on a weekend", key: "a" },
          { ts: NOW - 13 * 86_400_000, text: "SOL opened on a weekend", key: "b" },
          { ts: NOW - 20 * 86_400_000, text: "BTC opened on a weekend", key: "c" },
        ],
      };
    if (key === "POST /rules") {
      const source = String(b.source ?? "");
      const r: Rule = { ...customRules[0], id: Math.max(0, ...customRules.map((x) => x.id)) + 1, name: nameOf(source), source, enabled: !!b.enabled, last_error: null, last_run_at: null, failures: 0, updated_at: Date.now() };
      customRules = [...customRules, r];
      return r;
    }
    const one = /^(PUT|DELETE) \/rules\/(\d+)$/.exec(key);
    if (one) {
      const id = Number(one[2]);
      if (one[1] === "DELETE") {
        customRules = customRules.filter((r) => r.id !== id);
        return {};
      }
      const { reset_state: _reset, ...patch } = b as Partial<Rule> & { reset_state?: boolean };
      customRules = customRules.map((r) => (r.id === id ? { ...r, ...patch, ...(patch.source ? { name: nameOf(patch.source) } : {}), updated_at: Date.now() } : r));
      return customRules.find((r) => r.id === id);
    }
    return undefined;
  },
};

export default demo;
