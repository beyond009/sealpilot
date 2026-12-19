// Demo answers for the plugin manager (/api/kernel/*) and the built-in plugin's rpc. State lives until reload.
const NOW = Date.now();
const DAY = 86_400_000;

type Plugin = Record<string, unknown> & { id: string; enabled: boolean; trust: string; config: Record<string, unknown> | null };

const health = (): Plugin => ({
  id: "health.ios-shortcut",
  name: { zh: "iPhone 健康", en: "iPhone Health" },
  description: {
    zh: "每天早上由 iPhone 快捷指令发送睡眠、心率变异性、静息心率和步数，供状态记录使用。",
    en: "Last night's sleep, heart rate variability, resting heart rate and steps, sent each morning by an iPhone Shortcut, for the state-of-mind feature.",
  },
  version: "1.0.0",
  kind: "builtin",
  trust: "official",
  default_on: true,
  status: { state: "active" },
  enabled: true,
  auto_disabled: false,
  failures: 0,
  last_error: null,
  permissions: [
    { permission: "route:api", risk: "low" },
    { permission: "route:hook", risk: "medium" },
    { permission: "ui:settings.section", risk: "low" },
  ],
  events: { listen: [], emit: ["health.day@1"], waterfall: [], answer: [] },
  llm: null,
  inject: { required: [], optional: ["locale"] },
  config: { max_age_days: 31, keep_last_raw: true },
  secret_fields: [],
  config_schema: {
    title: "iPhone Health",
    type: "object",
    properties: {
      max_age_days: {
        type: "integer",
        title: "Oldest day accepted",
        minimum: 1,
        maximum: 366,
        default: 31,
        "x-i18n": {
          zh: { title: "最早可接收的天数", description: "一次发送中的日期（date 字段）最多可以早于今天多少天。" },
          en: { title: "Oldest day accepted", description: "How many days back a send may date its figures (the date field)." },
        },
      },
      keep_last_raw: {
        type: "boolean",
        title: "Keep the last send",
        default: true,
        "x-i18n": {
          zh: { title: "保留最近一次发送的原文", description: "在设置页面显示最近一次收到的原始内容（不会写入日志）。" },
          en: { title: "Keep the last send", description: "Show the last send as it arrived on the settings page (never logged)." },
        },
      },
    },
    additionalProperties: false,
  },
  hook: { path: "/hook/health.ios-shortcut/", token_set: false },
  extensions: {
    effects: ["route:api", "route:hook", "provide:health:ios-shortcut"],
    live_effects: 3,
    live_tasks: 0,
    routes: 1,
    hooks: 1,
    handlers: 0,
    services: [{ kind: "health", name: "ios-shortcut" }],
    ui: ["settings.section"],
    rpc: ["status"],
    tables: ["health_days"],
  },
  client: { bundle: "/plugins/health.ios-shortcut/client.js", sandbox: false },
});

const stats = (): Plugin => ({
  id: "acme.stats",
  name: { zh: "交易统计", en: "Trade statistics" },
  description: { zh: "胜率、盈亏比、回撤等统计，并提供 HTTP 接口。", en: "Win rate, profit factor, drawdown and more, also served over HTTP." },
  version: "0.1.0",
  kind: "wasm",
  trust: "developer",
  default_on: false,
  status: { state: "resolved" },
  enabled: false,
  auto_disabled: false,
  failures: 0,
  last_error: null,
  permissions: [
    { permission: "read:trades", risk: "medium" },
    { permission: "route:api", risk: "low" },
    { permission: "net:api.example.com", risk: "high" },
  ],
  events: { listen: ["trade.closed@1"], emit: [], waterfall: [], answer: [] },
  llm: null,
  inject: { required: [], optional: [] },
  config: null,
  secret_fields: ["api_key"],
  config_schema: null,
  hook: null,
  extensions: { effects: [], live_effects: 0, live_tasks: 0, routes: 0, hooks: 0, handlers: 0, services: [], ui: [], rpc: ["analyze"], tables: [] },
  client: null,
});

let plugins: Plugin[] = [health(), stats()];
let devMode = false;

export class DemoRefused extends Error {}

const find = (id: string) => {
  const p = plugins.find((x) => x.id === id);
  if (!p) throw new DemoRefused("no such plugin");
  return p;
};
const put = (p: Plugin) => {
  plugins = plugins.map((x) => (x.id === p.id ? p : x));
  return p;
};

function audit(id: string) {
  if (id !== "health.ios-shortcut") return [];
  return Array.from({ length: 9 }, (_, i) => ({ ts: NOW - i * DAY * 0.7, plugin: id, permission: i % 4 === 3 ? "route:hook" : "route:api", ok: i !== 5 }));
}

/** Returns undefined when the path is not a plugin route. */
export function pluginRoute(method: string, path: string, q: URLSearchParams, b: Record<string, unknown>): unknown {
  const key = `${method} ${path}`;
  if (key === "GET /kernel/plugins")
    return { plugins: devMode ? plugins : plugins.filter((p) => p.trust !== "developer"), services: [{ kind: "health", name: "ios-shortcut", provider: "health.ios-shortcut" }], dev_mode: devMode, rejected: [] };
  if (key === "GET /kernel/client-plugins")
    return {
      plugins: plugins
        .filter((p) => p.enabled && p.client)
        .map((p) => ({
          manifest: { id: p.id, name: p.name, version: p.version, sandbox: false, permissions: { ui: ["settings.section"] }, events: { listen: [] }, client: { remote: ["status"] } },
          bundle: (p.client as { bundle: string }).bundle,
          trust: p.trust,
          inject: [],
          active: true,
        })),
      services: plugins.some((p) => p.id === "health.ios-shortcut" && p.enabled) ? ["health", "locale", "trades", "accounts"] : ["locale", "trades", "accounts"],
      dev_mode: devMode,
    };
  if (key === "GET /kernel/audit") return { entries: audit(q.get("plugin") ?? ""), since: NOW - 7 * DAY };
  if (key === "GET /kernel/dev-mode") return { on: devMode, dir: "/app/data/plugins/dev", loaded: devMode ? ["acme.stats"] : [] };
  if (key === "PUT /kernel/dev-mode") {
    devMode = b.on === true;
    return { on: devMode, loaded: devMode ? ["acme.stats"] : [], errors: [] };
  }
  let m = /^(POST) \/kernel\/plugins\/([^/]+)\/(enable|disable)$/.exec(key);
  if (m) {
    const p = find(decodeURIComponent(m[2]));
    const on = m[3] === "enable";
    return put({ ...p, enabled: on, status: { state: on ? "active" : "stopped" }, extensions: { ...(p.extensions as object), effects: on && p.id === "health.ios-shortcut" ? ["route:api", "route:hook", "provide:health:ios-shortcut"] : [] } });
  }
  m = /^PUT \/kernel\/plugins\/([^/]+)\/config$/.exec(key);
  if (m) {
    const p = find(decodeURIComponent(m[1]));
    const days = b.max_age_days;
    if (p.id === "health.ios-shortcut" && (typeof days !== "number" || !Number.isInteger(days) || days < 1 || days > 366))
      throw Object.assign(new DemoRefused("the configuration does not match the plugin's schema"), { status: 400, details: ["/max_age_days: must be a whole number from 1 to 366"] });
    return put({ ...p, config: { ...(p.config ?? {}), ...b } });
  }
  m = /^(POST|DELETE) \/kernel\/plugins\/([^/]+)\/hook-token$/.exec(key);
  if (m) {
    const p = find(decodeURIComponent(m[2]));
    put({ ...p, hook: { ...(p.hook as object), token_set: m[1] === "POST" } });
    return m[1] === "POST" ? { token: "hk_demo00000000000000000000000000", path: `/hook/${p.id}/` } : { ok: true };
  }
  m = /^POST \/kernel\/plugins\/([^/]+)\/uninstall$/.exec(key);
  if (m) {
    const p = find(decodeURIComponent(m[1]));
    if (p.trust === "official") throw new DemoRefused("built-in plugins cannot be uninstalled; turn them off instead");
    plugins = plugins.filter((x) => x.id !== p.id);
    return { ok: true, dropped_tables: [] };
  }
  if (key === "POST /p/health.ios-shortcut/rpc/status") {
    const today = Math.floor(NOW / DAY);
    return {
      hook_path: "/hook/health.ios-shortcut/",
      last_at: NOW - 3 * 3_600_000,
      last_parsed: null,
      days: [372, 445, 318, 468, 401].map((s, i) => ({
        day: today - i,
        date: new Date((today - i) * DAY).toISOString().slice(0, 10),
        ts: NOW - i * DAY,
        sleep_min: s,
        hrv_ms: [38, 52, 31, 55, 47][i],
        resting_hr: [61, 56, 64, 55, 57][i],
        steps: [8412, 10230, 4120, 12011, 7310][i],
      })),
    };
  }
  return undefined;
}
