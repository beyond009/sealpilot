// The demo build has no server: every request to /api/... is answered here, in the browser, from
// the made-up history in data.ts. Changes (saving rules, adding a channel) live until the page
// reloads; anything that would reach an exchange or a message service is answered with a short note.
import type { AiView, Channel, RuleSettings } from "../api";
import type { BackupView } from "../Backups";
import { ACCOUNTS, ALERTS, STOCK_ACCOUNT, TRIPS, candles, dashboard, fillsOf, filterTrips, liveView } from "./data";
import { DemoFile, DemoRefused, RAW_BODY, RAW_SIZE, pluginRoute, type DemoEnv } from "./plugins";
import { initialLang } from "../i18n";
import { demoFailPrefix, demoOfflineSince, demoSlowMs } from "./knobs";
import { opsStatus, selftest, setWeekly } from "./ops";
import { OFFLINE_READS } from "../pwa/cacheRules";
import { OFFLINE_HEADER, offlineErrorBody } from "../pwa/offline";

// The page's language: the switch stores it, so the made-up answers follow it.
const zh = () => initialLang() === "zh";
const DEMO_NOTE_EN = "This is the demo: nothing reaches an exchange or a message service. Deploy your own SealPilot to use it for real.";
const DEMO_NOTE_ZH = "这是演示：不会连接交易所，也不会发送消息。部署你自己的 SealPilot 即可正式使用。";
const demoNote = () => (zh() ? DEMO_NOTE_ZH : DEMO_NOTE_EN);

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
let channels: Channel[] = [
  { id: 1, kind: "telegram", label: "My phone (Telegram)", enabled: true },
  { id: 2, kind: "email", label: "Daily report email", enabled: true },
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
  constructor(
    public lines: unknown[],
    public gaps?: number[],
  ) {}
}

/** The lines as a stream, each after its gap (ms), as a model's answer arrives. */
function pacedBody(lines: unknown[], gaps: number[]): ReadableStream<Uint8Array> {
  const enc = new TextEncoder();
  let i = 0;
  return new ReadableStream({
    async pull(c) {
      if (i >= lines.length) return c.close();
      await new Promise((r) => setTimeout(r, gaps[i] ?? 0));
      c.enqueue(enc.encode(JSON.stringify(lines[i++]) + "\n"));
    },
  });
}

/** What the plugins' demo.ts files may use of this page's made-up state. */
const env: DemoEnv = {
  lang: () => (zh() ? "zh" : "en"),
  ai: () => ai,
  setAi: (v) => {
    ai = v;
  },
  rules: () => rules,
  setRules: (r) => {
    rules = r;
  },
  ndjson: (lines, gaps) => new Ndjson(lines, gaps),
  refuse: (msg) => {
    throw new Refused(msg ?? demoNote());
  },
};

/** The made-up AI advice on the alerts, as it would come back with the alert language set to Chinese. */
const ADVICE_ZH: Record<number, string> = {
  6: "这笔空单已经扛过两次更高的高点。把止损放到昨日高点上方（约 1.5%），或者现在先平一半。",
  4: "你在盈利后马上开的仓平均是亏钱的。下一笔之前先把仓位降回平时的大小。",
};

// ---- backups: a daily run that went fine last night (or, with ?backup=fail, a GitHub failure) ----
const DAY_MS = 86_400_000;
const lastNight = () => {
  const d = new Date();
  d.setHours(3, 0, 12, 0);
  return d.getTime() > Date.now() ? d.getTime() - DAY_MS : d.getTime();
};
const nextRun = (hour: number) => {
  const d = new Date();
  d.setHours(hour, 0, 0, 0);
  return d.getTime() > Date.now() ? d.getTime() : d.getTime() + DAY_MS;
};
const backupFails = new URLSearchParams(window.location.search).get("backup") === "fail";
let backup: BackupView = {
  enabled: true,
  hour: 3,
  recipients: ["age1q7f8kc4mz6v0j9yx2ul5n3tqhw8drp4e6sgk0am2zcf9xv7ny3lsqe5w8d"],
  github: { repo: "me/sealpilot-backups", tag: "sealpilot-backups" },
  github_token_set: true,
  dir: "/app/data/backups",
  next_run_at: nextRun(3),
  running: false,
  status: {
    last_ok_at: backupFails ? lastNight() - DAY_MS : lastNight(),
    last_size: 4_404_019,
    last_file: null,
    last_destinations: ["local", "github"],
    last_attempt_at: lastNight(),
    last_error: backupFails ? "GitHub: find the release: HTTP 401 (the token is wrong or expired): Bad credentials" : null,
    last_error_at: backupFails ? lastNight() : null,
    alerted: backupFails,
  },
};

async function backupRoute(method: string, b: Record<string, unknown>): Promise<BackupView> {
  if (method === "PUT") {
    const recipients = (b.recipients as string[]) ?? [];
    if (recipients.some((r) => !/^age1[0-9a-z]{20,}$/.test(r))) throw new Refused(zh() ? "公钥应以 age1 开头（age-keygen 生成）。" : "A public key starts with age1 (from age-keygen).");
    if (b.enabled && recipients.length === 0) throw new Refused(zh() ? "开启每日备份前请先添加 age 公钥。" : "Add an age public key (age1…) before turning on the daily backup.");
    const repo = (b.github_repo as string | null) || null;
    backup = {
      ...backup,
      enabled: !!b.enabled,
      hour: Number(b.hour ?? 3),
      recipients,
      github: repo ? { repo, tag: (b.github_tag as string | null) || "sealpilot-backups" } : null,
      github_token_set: b.clear_github_token ? false : backup.github_token_set || !!b.github_token,
      next_run_at: b.enabled ? nextRun(Number(b.hour ?? 3)) : null,
    };
    return backup;
  }
  if (method === "POST") {
    await new Promise((r) => setTimeout(r, 1600));
    const at = Date.now();
    backup = {
      ...backup,
      status: { ...backup.status, last_ok_at: at, last_attempt_at: at, last_size: (backup.status.last_size ?? 4_400_000) + 1536, last_destinations: ["local", ...(backup.github ? ["github"] : [])], last_error: null, last_error_at: null, alerted: false },
    };
    return backup;
  }
  return backup;
}

const JOURNAL_ALIASES: Record<string, string> = {
  "/trade/notes": "/p/journal.notes/notes",
  "/journal/tags": "/p/journal.notes/tags",
  "/journal/tags/rename": "/p/journal.notes/tags/rename",
  "/plans": "/p/journal.plans/plans",
};

function tripByQuery(q: URLSearchParams) {
  return TRIPS.find((t) => t.account_id === Number(q.get("account")) && t.key === q.get("key")) ?? TRIPS[0];
}

async function route(method: string, path: string, q: URLSearchParams, body: unknown): Promise<unknown> {
  const b = (body ?? {}) as Record<string, unknown>;
  const key = `${method} ${path}`;
  // The journal plugins' old addresses, as the server keeps them.
  const alias = JOURNAL_ALIASES[path];
  const plug = pluginRoute(method, alias ?? path, q, b, env);
  if (plug !== undefined) return plug;
  switch (key) {
    case "GET /session":
      return { setup_needed: false, logged_in: true, source_url: "https://github.com/beyond009/sealpilot" };
    case "POST /login":
    case "POST /setup":
    case "POST /logout":
      return {};
    case "GET /accounts":
      return ACCOUNTS.map((a) => (a.id === HISTORY_ACCOUNT ? { ...a, history_running: historyRunning() } : a));
    case "GET /dashboard":
      return dashboard(filterTrips(q));
    case "GET /trips":
      return filterTrips(q);
    case "GET /candles": {
      // As the server: no candles for stock trades yet.
      if (Number(q.get("account")) === STOCK_ACCOUNT) return { source: "tastytrade", inst: q.get("inst") ?? "", bar_ms: 0, rows: [] };
      const t = TRIPS.find((x) => x.account_id === Number(q.get("account")) && x.inst === q.get("inst") && x.opened_ms === Number(q.get("from")));
      return candles(q.get("base") ?? "BTC", q.get("inst") ?? "", Number(q.get("from")), Number(q.get("to")), t?.entry_px ?? 0, t?.exit_px ?? 0);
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
    case "PUT /settings/app-url":
      return { kept: false };
    case "GET /trade/fills":
      return { fills: fillsOf(tripByQuery(q)) };
    case "GET /live":
      return liveView();
    case "GET /alerts":
      return q.get("before") ? [] : zh() ? ALERTS.map((a) => ({ ...a, advice: ADVICE_ZH[a.id] ?? a.advice })) : ALERTS;
    case "GET /settings/rules":
      return rules;
    case "PUT /settings/rules":
      rules = { ...rules, ...(b as Partial<RuleSettings>) };
      return rules;
    case "GET /report":
    case "POST /report":
      return {
        text: zh()
          ? "SealPilot 日报\n今日已实现：−28.70（上限 −150）\n平仓 3 笔（2 笔违反规则）\n持仓：BTC 多，SOL 空（没挂止损）\n\n今日违规：SOL 空单没挂止损；SOL 空单浮亏加仓。"
          : "SealPilot daily report\nRealized today: −28.70 (limit −150)\nTrades closed: 3 (2 broke a rule)\nOpen: BTC long, SOL short (no stop)\n\nRule breaks today: no stop on SOL short; added to a losing SOL short.",
        delivered: 0,
      };
    case "GET /channels":
      return channels;
    case "GET /ops/status":
      return opsStatus();
    case "POST /ops/selftest":
      return selftest(zh(), channels, rules.max_loss_usd);
    case "PUT /ops/selftest":
      return setWeekly(Boolean(b.weekly));
    case "POST /channels":
      channels = [...channels, { id: channels.length + 10, kind: ((b.config as { kind?: Channel["kind"] })?.kind ?? "telegram") as Channel["kind"], label: String(b.label ?? "New channel"), enabled: true }];
      return {};
    case "POST /channels/telegram-lookup":
      throw new Refused(demoNote());
    case "POST /p/notify.telegram/rpc/lookup":
      throw new Refused(demoNote());
    case "POST /p/notify.webpush/rpc/key":
      return { public_key: "BDemoDemoDemo" };
    case "GET /push":
      return [];
    case "GET /push/key":
    case "POST /push":
      throw new Refused(demoNote());
    case "PUT /settings/tz":
      return rules;
    case "GET /kernel/llm":
      return ai;
    case "PUT /kernel/llm":
      {
        // The app sends { settings, api_key? } like the real server; a bare settings object is accepted too.
        const body = (b ?? {}) as { settings?: Partial<AiView["settings"]>; api_key?: string };
        const next = body.settings ?? (b as Partial<AiView["settings"]>);
        ai = { ...ai, settings: { ...ai.settings, ...next } };
        if (body.api_key === "") ai = { ...ai, key_set: false, key_origin: null };
        else if (body.api_key) ai = { ...ai, key_set: true, key_origin: new URL(ai.settings.base_url).origin };
      }
      return ai;
    case "GET /backup":
    case "PUT /backup":
    case "POST /backup/run":
      return backupRoute(method, b);
    case "POST /kernel/llm/test":
      return { reply: "OK (demo)", ms: 420 };
    case "POST /kernel/llm/models":
      return { models: ["deepseek-chat", "deepseek-reasoner"] };
  }
  // The Binance account's full-history download, simulated so its progress can be seen.
  if (key === `POST /accounts/${HISTORY_ACCOUNT}/history-download`) {
    if (!historyRunning()) historyStart = Date.now();
    return {};
  }
  if (key === `GET /accounts/${HISTORY_ACCOUNT}/history-jobs`) return historyJobs();
  if (/^POST \/accounts\/\d+\/sync$/.test(key)) return {};
  // The notify.* channel plugins' rpc (the Channels page may call them directly).
  if (/^POST \/p\/notify\.[a-z]+\/rpc\/test$/.test(key)) return { ok: true };
  if (/^POST \/p\/notify\.[a-z]+\/rpc\/channels$/.test(key)) {
    const kind = key.split(".")[1].split("/")[0];
    return channels.filter((c) => c.kind === kind).map((c) => ({ ...c, live: c.enabled, status: null }));
  }
  // Writes on one item: accept the ones that only change this page, refuse the rest politely.
  if (/^(PATCH|DELETE) \/channels\/\d+$/.test(key)) {
    const id = Number(path.split("/")[2]);
    channels = method === "DELETE" ? channels.filter((c) => c.id !== id) : channels.map((c) => (c.id === id ? { ...c, ...(b as Partial<Channel>) } : c));
    return {};
  }
  // Re-check a key: the demo's exchanges answer as the stored state, after a moment.
  if (/^POST \/accounts\/\d+\/key-check$/.test(key)) {
    const a = ACCOUNTS.find((x) => x.id === Number(path.split("/")[2]));
    if (!a?.key_check) throw new Refused(demoNote());
    await new Promise((r) => setTimeout(r, 900));
    a.key_check = { ...a.key_check, checked_at: Date.now() };
    return { outcome: { outcome: "checked", state: a.key_check.state, problems: a.key_check.problems, issues: a.key_check.issues ?? [] }, key_check: a.key_check };
  }
  if (method !== "GET") throw new Refused(demoNote());
  console.warn("demo: no mock for", key);
  return {};
}

// ---- the simulated history download: one file every few seconds, back from today, stopping after 5 years ----
const HISTORY_ACCOUNT = 2;
const HISTORY_STEP_MS = 3500;
const HISTORY_YEARS = 5;
let historyStart: number | null = new URLSearchParams(window.location.search).get("history") === "1" ? Date.now() : null;
const historyFiles = () => (historyStart === null ? 0 : Math.floor((Date.now() - historyStart) / HISTORY_STEP_MS));
const historyRunning = () => historyStart !== null && historyFiles() < HISTORY_YEARS * 2;
function historyJobs() {
  if (historyStart === null) return [];
  const n = Math.min(historyFiles(), HISTORY_YEARS * 2);
  const year = 365 * 86_400_000;
  const out = [];
  // Newest first, as the server sends them: the file being prepared, then the finished ones.
  for (let i = Math.min(n, HISTORY_YEARS * 2 - 1); i >= 0; i--) {
    const y = Math.floor(i / 2);
    const end = historyStart - y * year;
    const done = i < n;
    out.push({ kind: i % 2 ? "income" : "trade", start_ms: end - year + 1, end_ms: end, status: done ? "done" : "waiting", rows: done ? 120 + y * 7 : null, message: null, requested_at: historyStart + i * HISTORY_STEP_MS });
  }
  return out;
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
    } else if (init?.body instanceof Blob) {
      // An uploaded file (import.csv): its text and size, for the plugin's demo to read.
      body = { [RAW_BODY]: await init.body.text(), [RAW_SIZE]: init.body.size };
    }
    // A short delay, so loading states show as they would against a server; calls that wait on a model take
    // longer. ?slow=1 adds 800 ms (?slow=<ms> any other amount) to see and screenshot loading states;
    // ?fail=<path prefix> fails those requests.
    const slow = /^\/api\/(ops\/selftest|kernel\/llm\/(test|models)|p\/ai\.coach\/(suggest|apply)|p\/ai\.precedent\/preview|p\/ai\.mind\/checkin)$/.test(url.pathname);
    await new Promise((r) => setTimeout(r, (slow ? 900 : 120) + demoSlowMs()));
    const offlineSince = demoOfflineSince();
    if (offlineSince !== null) {
      const head = { "content-type": "application/json", [OFFLINE_HEADER]: String(offlineSince) };
      // As the service worker answers with no network: kept reads come back marked, the rest fails.
      if (method !== "GET" || !OFFLINE_READS.some((r) => r.test(url.pathname))) {
        return new Response(JSON.stringify(offlineErrorBody(offlineSince)), { status: 503, headers: head });
      }
      const data = await route(method, url.pathname.slice(4), url.searchParams, body).catch(() => ({}));
      return new Response(JSON.stringify(data ?? {}), { status: 200, headers: head });
    }
    const fail = demoFailPrefix();
    if (fail && url.pathname.slice(4).startsWith(fail)) {
      return new Response(JSON.stringify({ error: "demo: failed on purpose (?fail=)" }), { status: 503, headers: { "content-type": "application/json" } });
    }
    try {
      const data = await route(method, url.pathname.slice(4), url.searchParams, body);
      if (data instanceof Ndjson) {
        if (data.gaps) return new Response(pacedBody(data.lines, data.gaps), { status: 200, headers: { "content-type": "application/x-ndjson" } });
        return new Response(data.lines.map((l) => JSON.stringify(l)).join("\n") + "\n", { status: 200, headers: { "content-type": "application/x-ndjson" } });
      }
      if (data instanceof DemoFile) return new Response(data.body, { status: 200, headers: { "content-type": data.type } });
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
