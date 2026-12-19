// Demo answers for the plugin manager (/api/kernel/*) and the built-in plugins' routes. State lives until reload.
// Each built-in plugin with a browser part may bring plugins/<dir>/client/demo.ts (default export: PluginDemo):
// its entry on the Plugins page and its answers under /api/p/<id>/. They are gathered here for the demo build.
import type { AiView, RuleSettings } from "../api";

type Localized = { zh: string; en: string };

/** A built-in plugin in the demo: what the Plugins page and the page's plugin host are told about it. */
export interface PluginDemo {
  id: string;
  name: Localized;
  description: Localized;
  /** The permissions as the Plugins page lists them. */
  permissions: { permission: string; risk: "low" | "medium" | "high" }[];
  ui: string[];
  remote: string[];
  listen?: string[];
  emit?: string[];
  /** Why the plugin uses the model (llm:use). */
  purpose?: Localized;
  /** The plugin's switch in the owner's AI settings: the demo answers rpc feature and set_feature with it. */
  feature?: string;
  /** Answers `${method} ${path}` under /api/p/<id> (path "/mind", "/rpc/settings"); undefined: not handled. */
  route?(key: string, q: URLSearchParams, body: Record<string, unknown>, env: DemoEnv): unknown;
}

/** The made-up state of the demo page that plugin demos may use. */
export interface DemoEnv {
  ai(): AiView;
  setAi(v: AiView): void;
  rules(): RuleSettings;
  setRules(r: RuleSettings): void;
  /** A newline-delimited JSON answer (a streamed chat). */
  ndjson(lines: unknown[]): unknown;
  /** Refuses politely (the demo reaches no service). */
  refuse(msg?: string): never;
}

const DEMOS: PluginDemo[] = Object.values(import.meta.glob<{ default: PluginDemo }>("../../../plugins/*/client/demo.ts", { eager: true })).map((m) => m.default);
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

const official = (d: PluginDemo): Plugin => ({
  id: d.id,
  name: d.name,
  description: d.description,
  version: "1.0.0",
  kind: "builtin",
  trust: "official",
  default_on: true,
  status: { state: "active" },
  enabled: true,
  auto_disabled: false,
  failures: 0,
  last_error: null,
  permissions: d.permissions,
  events: { listen: d.listen ?? [], emit: d.emit ?? [], waterfall: [], answer: [] },
  llm: d.purpose ? { purpose: d.purpose } : null,
  inject: { required: [], optional: [] },
  config: null,
  secret_fields: [],
  config_schema: null,
  hook: null,
  extensions: { effects: d.permissions.map((p) => p.permission), live_effects: d.permissions.length, live_tasks: 0, routes: 1, hooks: 0, handlers: d.listen?.length ?? 0, services: [], ui: d.ui, rpc: d.remote, tables: [] },
  client: { bundle: `/plugins/${d.id}/client.js`, sandbox: false },
});

let plugins: Plugin[] = [health(), ...DEMOS.map(official), stats()];

/** The AI feature rpcs, answered from the owner's demo AI settings as the server would. */
function featureRpc(d: PluginDemo, method: string, b: Record<string, unknown>, env: DemoEnv): unknown {
  const f = d.feature as keyof AiView["settings"]["features"];
  const view = () => {
    const s = env.ai().settings;
    const settings = f === "weekly_review" ? { weekly_day: s.weekly_day } : f === "alert_advice" ? { alert_hourly_limit: s.alert_hourly_limit } : {};
    return { on: s.enabled && s.features[f], ai_on: s.enabled, model: s.model, settings, ready: true, why: null };
  };
  if (method === "feature") return view();
  if (method !== "set_feature") return undefined;
  const ai = env.ai();
  let s = { ...ai.settings, ...((b.settings as object) ?? {}) };
  // With AI off, the switches left from before do not come back on with this one.
  const base = s.enabled ? s.features : (Object.fromEntries(Object.keys(s.features).map((k) => [k, false])) as typeof s.features);
  const features = { ...base, [f]: typeof b.on === "boolean" ? b.on : s.enabled && s.features[f] };
  s = { ...s, features, enabled: Object.values(features).some(Boolean) };
  env.setAi({ ...ai, settings: s });
  return view();
}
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
export function pluginRoute(method: string, path: string, q: URLSearchParams, b: Record<string, unknown>, env: DemoEnv): unknown {
  const key = `${method} ${path}`;
  const own = /^\/p\/([^/]+)(\/.*)$/.exec(path);
  const demo = own && DEMOS.find((d) => d.id === own[1]);
  if (own && demo) {
    if (!plugins.some((p) => p.id === demo.id && p.enabled)) throw Object.assign(new DemoRefused("not found"), { status: 404 });
    const rpc = /^\/rpc\/(\w+)$/.exec(own[2]);
    const r = rpc && demo.feature && method === "POST" ? featureRpc(demo, rpc[1], b, env) : undefined;
    return r !== undefined ? r : demo.route?.(`${method} ${own[2]}`, q, b, env);
  }
  if (key === "GET /kernel/plugins")
    return { plugins: devMode ? plugins : plugins.filter((p) => p.trust !== "developer"), services: [{ kind: "health", name: "ios-shortcut", provider: "health.ios-shortcut" }], dev_mode: devMode, rejected: [] };
  if (key === "GET /kernel/client-plugins")
    return {
      plugins: plugins
        .filter((p) => p.enabled && p.client)
        .map((p) => ({
          manifest: {
            id: p.id,
            name: p.name,
            version: p.version,
            sandbox: false,
            permissions: { ui: (p.extensions as { ui: string[] }).ui },
            events: { listen: (p.events as { listen: string[] }).listen },
            client: { remote: (p.extensions as { rpc: string[] }).rpc },
          },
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
