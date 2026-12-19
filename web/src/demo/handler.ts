// The demo build has no server: every request to /api/... is answered here, in the browser, from
// the made-up history in data.ts. Changes (saving rules, adding a channel) live until the page
// reloads; anything that would reach an exchange or a message service is answered with a short note.
import type { AiView, Channel, RuleSettings } from "../api";
import spec from "../../../docs/custom-rules.md?raw";
import { ACCOUNTS, ALERTS, NOW, TRIPS, candles, dashboard, fillsOf, filterTrips, liveView } from "./data";
import { demoTrial } from "./trial";
import { DemoRefused, pluginRoute } from "./plugins";
import type { PositionPlan, TagSettings, TripNote } from "../journal";

const DEMO_NOTE = "This is the demo: nothing reaches an exchange or a message service. Deploy your own SealPilot to use it for real.";

let rules: RuleSettings = {
  tz_offset_min: -new Date().getTimezoneOffset(),
  tz_name: Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC",
  tz_source: "browser",
  alert_lang: "en",
  push_orders: false,
  note_prompts: true,
  daily_report: true,
  report_at: "23:55",
  max_loss_usd: 50,
  max_open_risk_mult: 3,
  max_hold_hours: 48,
  cooldown_after_win_min: 30,
  daily_loss_limit_usd: 150,
  max_same_direction: 3,
  watchlist: [],
  no_stop_grace_min: 5,
  remind_min: 60,
  enabled: { no_stop: true, risk_cap: true, open_risk: true, add_loser: true, long_hold: true, crowded: true, win_rush: true, daily_limit: true, loss_cap: true, liquidation: true, off_list: false },
};
// A few notes on recent made-up trades, so the notes part shows something.
let tripNotes: TripNote[] = TRIPS.slice(0, 40)
  .filter((_, i) => i % 6 === 1)
  .map((t, i) => {
    const off = t.rules.length > 0;
    return {
      account_id: t.account_id,
      key: t.key,
      note: off
        ? ["Saw it run and jumped in without a stop. Exactly the trade I keep saying I won't take.", "Down early, added instead of cutting. Waited for it to come back."][i % 2]
        : ["Clean retest of the range high, stop under the wick, took half at 2R.", ""][i % 2],
      tags: off ? (i % 2 ? ["addedLoser", "heldTooLong"] : ["chase", "fomo"]) : ["plan", "pullback"],
      plan: !off,
      // A planned stop 1% away on the trades marked to plan, so the R figures show.
      stop: off ? null : Number((t.dir === "long" ? t.entry_px * 0.99 : t.entry_px * 1.01).toPrecision(6)),
      updated_at: t.closed_ms + 3_600_000,
    };
  });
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
let tagSettings: TagSettings = { tags: ["range fade"], hidden_presets: [] };

let channels: Channel[] = [
  { id: 1, kind: "telegram", label: "My phone (Telegram)", enabled: true },
  { id: 2, kind: "email", label: "Daily report email", enabled: true },
];
let customRules = [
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
let ai: AiView = {
  settings: {
    enabled: true,
    preset: "deepseek",
    protocol: "openai",
    base_url: "https://api.deepseek.com",
    model: "deepseek-chat",
    max_tokens: 1200,
    features: { ask: true, rule_coach: true, precedent: true, mind: true, trade_review: true, daily_note: true, weekly_review: false, alert_advice: true },
    weekly_day: 0,
    daily_limit: 50,
    alert_hourly_limit: 6,
    timeout_s: 60,
  },
  key_set: true,
  key_origin: "https://api.deepseek.com",
  usage: { today_requests: 4, last_30_days: [{ feature: "ask", requests: 31, input_tokens: 61200, output_tokens: 14800 }, { feature: "trade_review", requests: 12, input_tokens: 20100, output_tokens: 5300 }] },
};

class Refused extends Error {}
/** A response sent as newline-delimited JSON (the AI chat's lookups, then its answer). */
class Ndjson {
  constructor(public lines: unknown[]) {}
}

function tripByQuery(q: URLSearchParams) {
  return TRIPS.find((t) => t.account_id === Number(q.get("account")) && t.key === q.get("key")) ?? TRIPS[0];
}

function askAnswer(question: string) {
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

let DEMO_CHECKIN: Record<string, unknown> | null = null;
let DEMO_HEALTH_ON = true;

/** iPhone Health: a week of made-up mornings. */
function demoHealth() {
  const today = Math.floor(Date.now() / 86_400_000);
  const sleep = [372, 445, 318, 468, 401, 289, 430];
  const days = sleep.map((m, i) => ({
    day: today - i,
    date: new Date((today - i) * 86_400_000).toISOString().slice(0, 10),
    ts: (today - i) * 86_400_000 + 8.5 * 3_600_000,
    sleep_min: m,
    hrv_ms: [38, 52, 31, 55, 47, 29, 50][i],
    resting_hr: [61, 56, 64, 55, 57, 66, 56][i],
    steps: [8412, 10230, 4120, 12011, 7310, 3302, 9876][i],
  }));
  return DEMO_HEALTH_ON
    ? {
        token_set: true,
        last_at: days[0].ts,
        last_raw: '{"sleep":"1 hr 32 min\\n2 hr 6 min\\n2 hr 34 min","hrv":"38 ms","resting_hr":"61 count/min","steps":"8,412"}',
        last_parsed: { day: days[0].date, sleep_min: 372, hrv_ms: 38, resting_hr: 61, steps: 8412, dropped: [] },
        days,
        app_url: null,
      }
    : { token_set: false, last_at: null, last_raw: null, last_parsed: null, days: [], app_url: null };
}

/** State of mind: three weeks of made-up check-ins and how those days went. */
function demoMind() {
  const g = (by: string, group: string, days: number, avg: number, tpd: number, brk: number) => ({ by, group, days, avg_net_per_day: avg, trades_per_day: tpd, rule_break_share: brk, enough: days >= 3 });
  return {
    today: DEMO_CHECKIN,
    health_today: DEMO_HEALTH_ON ? demoHealth().days[0] : null,
    recent: [],
    insights: {
      checkin_days: 21,
      health_days: 19,
      all_checkin_days: { avg_net_per_day: -12 },
      groups: [
        g("sleep", "poor (1-2)", 6, -186, 7.5, 0.41),
        g("sleep", "good (4-5)", 9, 64, 3.2, 0.12),
        g("stress", "high (4-5)", 5, -142, 6.8, 0.38),
        g("stress", "low (1-2)", 8, 51, 3.0, 0.1),
        g("tag", "revenge", 4, -233, 8.3, 0.52),
        g("tag", "calm", 7, 72, 2.9, 0.08),
        g("sleep_hours", "under 6 h", 5, -201, 7.9, 0.44),
        g("sleep_hours", "7 h or more", 8, 58, 3.1, 0.11),
        g("hrv", "low (below 85% of usual)", 4, -167, 6.5, 0.39),
        g("hrv", "usual", 11, 22, 4.0, 0.17),
      ],
    },
    today_facts: { closed_today: 4, net_today: -212, losing_streak_now: 3 },
    preset_tags: ["fomo", "revenge", "bored", "tired", "overconfident", "anxious", "calm", "focused"],
  };
}

function calmAnswer(q: string) {
  if (/[\u4e00-\u9fff]/.test(q)) {
    return [
      "连亏三笔之后想扳回来，这很正常，几乎每个交易者都会有。先别急着做决定。",
      "",
      "看你自己的记录：打了「想扳回来」的那 4 天，平均每天亏 **233 USD**，一天要做 8 笔，超过一半违规。今天已经亏了 212，正是那种日子的开头。",
      "",
      "现在试试这样：离开屏幕 10 分钟，慢慢呼吸几次。回来后如果还想交易，先在笔记里写下这一笔的理由和止损。写不出来，今天就到这里。",
      "",
      "你现在最想做的是什么？",
      "",
      "_这是演示页的固定回答。_",
    ].join("\n");
  }
  return [
    "Wanting to win it back after three losses is normal; almost every trader feels it. Don't decide anything yet.",
    "",
    "Your own record: on the 4 days you tagged “want to win it back” you lost **233 USD** a day on average, with 8 trades and over half breaking a rule. Today you're already down 212: that's how those days start.",
    "",
    "Try this: step away from the screen for 10 minutes and breathe slowly. If you still want to trade after, write the reason and the stop in a note first. If you can't, call it a day.",
    "",
    "What do you most want to do right now?",
    "",
    "_A canned answer in the demo._",
  ].join("\n");
}

async function route(method: string, path: string, q: URLSearchParams, body: unknown): Promise<unknown> {
  const b = (body ?? {}) as Record<string, unknown>;
  const key = `${method} ${path}`;
  const plug = pluginRoute(method, path, q, b);
  if (plug !== undefined) return plug;
  switch (key) {
    case "GET /session":
      return { setup_needed: false, logged_in: true };
    case "POST /login":
    case "POST /setup":
    case "POST /logout":
      return {};
    case "GET /accounts":
      return ACCOUNTS;
    case "GET /dashboard":
      return dashboard(filterTrips(q));
    case "GET /trips":
      return filterTrips(q);
    case "GET /candles": {
      const t = TRIPS.find((x) => x.account_id === Number(q.get("account")) && x.inst === q.get("inst") && x.opened_ms === Number(q.get("from")));
      return candles(q.get("base") ?? "BTC", q.get("inst") ?? "", Number(q.get("from")), Number(q.get("to")), t?.entry_px ?? 0, t?.exit_px ?? 0);
    }
    case "GET /trade/notes":
      return tripNotes;
    case "PUT /trade/notes": {
      const n = b as unknown as TripNote;
      const rest = tripNotes.filter((x) => !(x.account_id === n.account_id && x.key === n.key));
      const empty = !n.note?.trim() && !(n.tags ?? []).length && (n.plan ?? null) === null;
      tripNotes = empty ? rest : [...rest, { ...n, updated_at: Date.now() }];
      return empty ? null : n;
    }
    case "GET /trade/observed-stops":
      // Stops "seen" by the monitor on a few recent trades without a written one.
      return TRIPS.slice(0, 30)
        .filter((_, i) => i % 5 === 3)
        .map((t) => ({
          account_id: t.account_id,
          base: t.base,
          dir: t.dir,
          opened_ms: t.opened_ms,
          stop_px: Number((t.dir === "long" ? t.entry_px * 0.985 : t.entry_px * 1.015).toPrecision(6)),
        }));
    case "GET /plans":
      return plans;
    case "PUT /plans": {
      const p = b as unknown as PositionPlan;
      const same = (x: PositionPlan) => x.account_id === p.account_id && x.base === p.base && x.dir === p.dir && x.opened_ms === p.opened_ms;
      const empty = !p.reason?.trim() && !p.stop && !p.target;
      plans = empty ? plans.filter((x) => !same(x)) : [{ ...p, updated_at: Date.now() }, ...plans.filter((x) => !same(x))];
      return empty ? null : p;
    }
    case "PUT /settings/app-url":
      return { kept: false };
    case "GET /journal/tags":
      return tagSettings;
    case "PUT /journal/tags":
      tagSettings = b as unknown as TagSettings;
      return tagSettings;
    case "POST /journal/tags/rename": {
      const from = String(b.from);
      const to = String(b.to).trim();
      tagSettings = { ...tagSettings, tags: tagSettings.tags.map((x) => (x === from ? to : x)) };
      tripNotes = tripNotes.map((n) => ({ ...n, tags: n.tags.map((x) => (x === from ? to : x)) }));
      return tagSettings;
    }
    case "GET /trade/fills":
      return { fills: fillsOf(tripByQuery(q)) };
    case "GET /live":
      return liveView();
    case "GET /alerts":
      return q.get("before") ? [] : ALERTS;
    case "GET /settings/rules":
      return rules;
    case "PUT /settings/rules":
      rules = { ...rules, ...(b as Partial<RuleSettings>) };
      return rules;
    case "GET /report":
    case "POST /report":
      return {
        text: "SealPilot daily report\nRealized today: −28.70 (limit −150)\nTrades closed: 3 (2 broke a rule)\nOpen: BTC long, SOL short (no stop)\n\nRule breaks today: no stop on SOL short; added to a losing SOL short.",
        delivered: 0,
      };
    case "GET /channels":
      return channels;
    case "POST /channels":
      channels = [...channels, { id: channels.length + 10, kind: ((b.config as { kind?: Channel["kind"] })?.kind ?? "telegram") as Channel["kind"], label: String(b.label ?? "New channel"), enabled: true }];
      return {};
    case "POST /channels/telegram-lookup":
      throw new Refused(DEMO_NOTE);
    case "GET /push":
      return [];
    case "GET /push/key":
    case "POST /push":
      throw new Refused(DEMO_NOTE);
    case "GET /trial":
      return demoTrial(rules);
    case "PUT /settings/tz":
      return rules;
    case "GET /custom-rules":
      return customRules;
    case "GET /custom-rules/spec":
      return spec;
    case "POST /custom-rules/test":
      return {
        name: "No new trades on weekends",
        description: "Weekend liquidity is thin; I lose more there.",
        now: [],
        now_logs: [],
        now_error: null,
        days: 90,
        runs: 2160,
        trades: 118,
        total_alerts: 14,
        alerts: [
          { ts: NOW - 6 * 86_400_000, text: "ETH opened on a weekend", key: "a" },
          { ts: NOW - 13 * 86_400_000, text: "SOL opened on a weekend", key: "b" },
          { ts: NOW - 20 * 86_400_000, text: "BTC opened on a weekend", key: "c" },
        ],
      };
    case "POST /custom-rules": {
      const r = { ...customRules[0], id: customRules.length + 10, name: String(b.name ?? "New rule"), source: String(b.source ?? ""), enabled: false, last_error: null, failures: 0, updated_at: Date.now() };
      customRules = [...customRules, r];
      return r;
    }
    case "GET /ai/settings":
      return ai;
    case "PUT /ai/settings":
      {
        // The app sends { settings, api_key? } like the real server; a bare settings object is accepted too.
        const body = (b ?? {}) as { settings?: Partial<AiView["settings"]>; api_key?: string };
        const next = body.settings ?? (b as Partial<AiView["settings"]>);
        ai = { ...ai, settings: { ...ai.settings, ...next } };
        if (body.api_key === "") ai = { ...ai, key_set: false, key_origin: null };
        else if (body.api_key) ai = { ...ai, key_set: true, key_origin: new URL(ai.settings.base_url).origin };
      }
      return ai;
    case "POST /ai/ask/stream": {
      if ((b as { mode?: string }).mode === "calm") {
        const q = String((b.messages as { content: string }[] | undefined)?.at(-1)?.content ?? "");
        const answer = { text: calmAnswer(q), tools_used: ["my_state", "trade_stats"], usage: { input: 1800, output: 200 }, requests: 3, truncated: false };
        return new Ndjson([{ type: "tool", name: "my_state", args: {} }, { type: "tool", name: "trade_stats", args: { group_by: "day" } }, { type: "answer", answer }]);
      }
      // The chat streams its lookups as NDJSON lines, then the answer.
      const answer = { text: askAnswer(String((b.messages as { content: string }[] | undefined)?.at(-1)?.content ?? "")), tools_used: ["trade_stats", "list_trades"], usage: { input: 2100, output: 260 }, requests: 3, truncated: false };
      return new Ndjson([
        { type: "tool", name: "trade_stats", args: { group_by: "rule" } },
        { type: "tool", name: "trade_stats", args: { group_by: "month" } },
        { type: "tool", name: "list_trades", args: { sort: "net", limit: 10 } },
        { type: "answer", answer },
      ]);
    }
    case "POST /ai/ask":
      return { text: askAnswer(String((b.messages as { content: string }[] | undefined)?.at(-1)?.content ?? b.question ?? "")), tools_used: ["dashboard", "trips"], usage: { input: 2100, output: 260 }, requests: 2, truncated: false };
    case "GET /ai/review":
    case "POST /ai/review": {
      const t = method === "GET" ? tripByQuery(q) : TRIPS.find((x) => x.account_id === Number(b.account) && x.key === b.key) ?? TRIPS[0];
      return {
        text:
          t.net < 0
            ? `**What happened.** ${t.dir === "long" ? "Long" : "Short"} ${t.base}, ${t.orders ?? 2} orders, closed at ${t.net.toFixed(2)}.\n\n**Rules.** ${t.rules.length ? t.rules.join(", ").replaceAll("_", " ") : "None broken"}.\n\n**Next time.** Decide the stop before the entry and do not add while the trade is under water.`
            : `**What happened.** ${t.dir === "long" ? "Long" : "Short"} ${t.base} closed at +${t.net.toFixed(2)}.\n\n**Keep.** Size stayed normal and the exit came at your planned level.`,
        model: "deepseek-chat (demo)",
        created_at: NOW - 3_600_000,
      };
    }
    case "GET /mind":
      return demoMind();
    case "GET /health":
      return demoHealth();
    case "POST /health/token":
      DEMO_HEALTH_ON = true;
      return { token: "sph_demo0000000000000000000000000000" };
    case "DELETE /health/token":
      DEMO_HEALTH_ON = false;
      return { ok: true };
    case "PUT /mind/checkin": {
      const c = { ...(b as object), day: Math.floor(Date.now() / 86_400_000), ts: Date.now() } as Record<string, unknown>;
      DEMO_CHECKIN = c;
      return c;
    }
    case "GET /ai/precedents":
      return { items: demoPrecedents() };
    case "POST /ai/precedents/preview":
      return { items: [demoPrecedents()[0]].map((x) => ({ ...x, id: undefined, sent: undefined })), open: 2 };
    case "POST /ai/rules/suggest": {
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
    }
    case "POST /ai/test":
      return { reply: "OK (demo)", ms: 420 };
    case "POST /ai/models":
      return { models: ["deepseek-chat", "deepseek-reasoner"] };
    case "POST /ai/weekly":
      return { title: "Week in review (demo)", text: askAnswer("week"), delivered: 0 };
    case "GET /mcp":
      return { enabled: false, token_set: false, token_created_at: null, calls_30_days: 0, last_used_at: null };
  }
  // Writes on one item: accept the ones that only change this page, refuse the rest politely.
  if (/^(PATCH|DELETE) \/channels\/\d+$/.test(key)) {
    const id = Number(path.split("/")[2]);
    channels = method === "DELETE" ? channels.filter((c) => c.id !== id) : channels.map((c) => (c.id === id ? { ...c, ...(b as Partial<Channel>) } : c));
    return {};
  }
  if (/^PUT \/custom-rules\/\d+$/.test(key)) {
    const id = Number(path.split("/")[2]);
    customRules = customRules.map((r) => (r.id === id ? { ...r, ...(b as object), updated_at: Date.now() } : r));
    return customRules.find((r) => r.id === id);
  }
  if (/^DELETE \/custom-rules\/\d+$/.test(key)) {
    const id = Number(path.split("/")[2]);
    customRules = customRules.filter((r) => r.id !== id);
    return {};
  }
  if (method !== "GET") throw new Refused(DEMO_NOTE);
  console.warn("demo: no mock for", key);
  return {};
}

/** Answer /api/... requests in the browser. Installed once, before the app starts. */
export function installDemo() {
  const real = window.fetch.bind(window);
  window.fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(typeof input === "string" ? input : input instanceof URL ? input.href : input.url, window.location.href);
    if (url.origin !== window.location.origin || !url.pathname.startsWith("/api/")) return real(input, init);
    const method = (init?.method ?? "GET").toUpperCase();
    let body: unknown;
    if (typeof init?.body === "string") {
      try {
        body = JSON.parse(init.body);
      } catch {
        body = undefined;
      }
    }
    // A short delay, so loading states show as they would against a server.
    await new Promise((r) => setTimeout(r, 120));
    try {
      const data = await route(method, url.pathname.slice(4), url.searchParams, body);
      if (data instanceof Ndjson) {
        return new Response(data.lines.map((l) => JSON.stringify(l)).join("\n") + "\n", { status: 200, headers: { "content-type": "application/x-ndjson" } });
      }
      const text = typeof data === "string" ? data : JSON.stringify(data ?? {});
      return new Response(text, { status: 200, headers: { "content-type": typeof data === "string" ? "text/markdown" : "application/json" } });
    } catch (e) {
      if (e instanceof DemoRefused) {
        const x = e as DemoRefused & { status?: number; details?: unknown };
        return new Response(JSON.stringify({ error: x.message, details: x.details }), { status: x.status ?? 409, headers: { "content-type": "application/json" } });
      }
      const msg = e instanceof Refused ? e.message : String(e);
      return new Response(JSON.stringify({ error: msg }), { status: e instanceof Refused ? 409 : 500, headers: { "content-type": "application/json" } });
    }
  };
}
