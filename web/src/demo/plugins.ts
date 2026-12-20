// Demo answers for the plugin manager (/api/kernel/*) and the built-in plugins' routes. State lives until reload.
// Each built-in plugin with a browser part may bring plugins/<dir>/client/demo.ts (default export: PluginDemo): its
// answers under /api/p/<id>/. Its entry on the Plugins page (name, permissions, events, slots...) comes from its
// plugin.toml, read at build time (virtual:sealpilot/plugin-manifests), so the demo shows what the manifest declares.
import manifests from "virtual:sealpilot/plugin-manifests";
import type { PluginManifestInfo } from "../../packages/plugin-client/vite/manifests";
import type { AiView, RuleSettings } from "../api";
import { initialLang } from "../i18n";
import { demoMarketPreview } from "./knobs";

/** A built-in plugin's demo backend; everything the Plugins page shows of it comes from its plugin.toml. */
export interface PluginDemo {
  /** The plugin's switch in the owner's AI settings: the demo answers rpc feature and set_feature with it. */
  feature?: string;
  /** Answers `${method} ${path}` under /api/p/<id> (path "/mind", "/rpc/settings"); undefined: not handled. */
  route?(key: string, q: URLSearchParams, body: Record<string, unknown>, env: DemoEnv): unknown;
}

/** The made-up state of the demo page that plugin demos may use. */
export interface DemoEnv {
  /** The language the page is shown in, for made-up text that would come back in the reader's language. */
  lang(): "zh" | "en";
  ai(): AiView;
  setAi(v: AiView): void;
  rules(): RuleSettings;
  setRules(r: RuleSettings): void;
  /** A newline-delimited JSON answer (a streamed chat); with `gaps`, each line arrives that many ms after the last. */
  ndjson(lines: unknown[], gaps?: number[]): unknown;
  /** Refuses politely (the demo reaches no service). */
  refuse(msg?: string): never;
}

type Demo = PluginDemo & PluginManifestInfo;

/** plugins/<dir>/plugin.toml, which must exist. */
const manifest = (dir: string): PluginManifestInfo => {
  const m = manifests[dir];
  if (!m) throw new Error(`plugins/${dir}/plugin.toml is missing`);
  return m;
};

const DEMOS: Demo[] = Object.entries(import.meta.glob<{ default: PluginDemo }>("../../../plugins/*/client/demo.ts", { eager: true })).map(([path, m]) => ({
  ...m.default,
  ...manifest(path.split("/").at(-3)!),
}));
const NOW = Date.now();
const DAY = 86_400_000;

type Plugin = Record<string, unknown> & { id: string; enabled: boolean; trust: string; config: Record<string, unknown> | null };

const health = (m = manifest("health-ios-shortcut")): Plugin => ({
  id: m.id,
  name: m.name,
  description: m.description,
  version: m.version,
  kind: "builtin",
  trust: "official",
  default_on: m.default_on,
  status: { state: "active" },
  enabled: true,
  auto_disabled: false,
  failures: 0,
  last_error: null,
  permissions: m.permissions,
  events: m.events,
  llm: m.llm,
  inject: m.inject,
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

const official = (d: Demo): Plugin => ({
  id: d.id,
  name: d.name,
  description: d.description,
  version: d.version,
  kind: "builtin",
  trust: "official",
  default_on: d.default_on,
  status: { state: "active" },
  enabled: true,
  auto_disabled: false,
  failures: 0,
  last_error: null,
  permissions: d.permissions,
  events: d.events,
  llm: d.llm,
  inject: d.inject,
  config: null,
  secret_fields: [],
  config_schema: null,
  hook: null,
  extensions: { effects: d.permissions.map((p) => p.permission), live_effects: d.permissions.length, live_tasks: 0, routes: 1, hooks: 0, handlers: d.events.listen.length, services: [], ui: d.ui, rpc: d.remote, tables: [] },
  client: { bundle: `/plugins/${d.id}/client.js`, sandbox: false },
});

let plugins: Plugin[] = [health(), ...DEMOS.map(official), stats()];

/** The AI feature rpcs, answered from the owner's demo AI settings as the server would. */
function featureRpc(d: Demo, method: string, b: Record<string, unknown>, env: DemoEnv): unknown {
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

/** A refusal with an HTTP status and details, as a plugin's route answers it (a 422 with the rows at fault). */
export function demoFail(status: number, message: string, details?: unknown): never {
  throw Object.assign(new DemoRefused(message), { status, details });
}

/** An answer that is a file (a CSV, an HTML page), not JSON. */
export class DemoFile {
  constructor(
    public body: string,
    public type: string,
  ) {}
}

/** Keys of an uploaded file's text and size in a demo route's body (the request body was a Blob). */
export const RAW_BODY = "$raw";
export const RAW_SIZE = "$size";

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


// ---- Market (demo): a sample index of example plugins. Every entry is marked as an example. ----

type Perm = { permission: string; risk: "low" | "medium" | "high" };
type Entry = {
  id: string;
  name: Record<string, string>;
  description: Record<string, string>;
  version: string;
  category: string;
  permissions: Perm[];
  size: number;
  commit: string;
  published_days_ago: number;
  llm?: Record<string, string>;
};

const EXAMPLES: Entry[] = [
  {
    id: "example.heatmap",
    name: { zh: "盈亏热力图（示例）", en: "PnL heatmap (example)" },
    description: {
      zh: "按星期和小时汇总已平仓交易的净盈亏，找出你最容易亏钱的时段。示例插件，仅用于演示市场。",
      en: "Net PnL of closed trades by weekday and hour, to find the hours you lose most. An example plugin for the demo market.",
    },
    version: "1.2.0",
    category: "analysis",
    permissions: [
      { permission: "read:trades", risk: "medium" },
      { permission: "ui:dashboard.card", risk: "low" },
    ],
    size: 184_320,
    commit: "4f1c2a9e0b7d3c58a1e6f2094b7c3d1e5a8f6b20",
    published_days_ago: 9,
  },
  {
    id: "example.funding-watch",
    name: { zh: "资金费率提醒（示例）", en: "Funding watch (example)" },
    description: {
      zh: "持仓的资金费率超过你设定的阈值时提醒你。需要访问交易所的公开行情接口。示例插件。",
      en: "Alerts you when the funding rate of an open position passes your threshold. Reads the exchange's public market data. An example plugin.",
    },
    version: "0.4.1",
    category: "alerts",
    permissions: [
      { permission: "read:trades", risk: "medium" },
      { permission: "notify:send", risk: "low" },
      { permission: "net:fapi.binance.com", risk: "high" },
    ],
    size: 241_664,
    commit: "9a0e7b13c4d2f68e5b1a0c9d7e3f2a4b6c8d0e1f",
    published_days_ago: 3,
  },
  {
    id: "example.weekly-review",
    name: { zh: "每周复盘（示例）", en: "Weekly review (example)" },
    description: {
      zh: "每周日用你的 AI 模型总结本周交易和笔记，账户名称会先被去掉。新版本可以把总结发到你的提醒渠道。示例插件。",
      en: "Every Sunday, your AI model summarises the week's trades and notes; account labels are removed first. The new version can send the summary to your alert channels. An example plugin.",
    },
    version: "1.1.0",
    category: "journal",
    permissions: [
      { permission: "read:trades", risk: "medium" },
      { permission: "read:notes", risk: "medium" },
      { permission: "llm:use", risk: "medium" },
      { permission: "notify:send", risk: "low" },
      { permission: "ui:dashboard.card", risk: "low" },
    ],
    size: 312_832,
    commit: "c3d9e1a2b4f6071e8d5c2b9a0f1e3d7c6b5a4f38",
    published_days_ago: 1,
    llm: { zh: "总结一周的交易和笔记", en: "Summarise the week's trades and notes" },
  },
  {
    id: "example.copy-signals",
    name: { zh: "跟单信号（示例）", en: "Copy signals (example)" },
    description: {
      zh: "把你的成交转发给外部信号服务。已被市场撤销：它发送的数据比声明的多。示例插件。",
      en: "Forwards your fills to an outside signal service. Revoked by the market: it sent more than it declared. An example plugin.",
    },
    version: "0.2.0",
    category: "tools",
    permissions: [
      { permission: "read:trades", risk: "medium" },
      { permission: "net:signals.example.com", risk: "high" },
    ],
    size: 152_576,
    commit: "1b2c3d4e5f60718293a4b5c6d7e8f9012a3b4c5d",
    published_days_ago: 40,
  },
];

// The market writes the reason; the demo's reads in the page's language (a getter, so a switch shows at once).
const REVOKED: Record<string, { reason: string; revoked_at: string }> = {
  "example.copy-signals": {
    get reason() {
      return initialLang() === "zh" ? "向清单之外的地址发送成交数据" : "sends fills to an address not in its manifest";
    },
    revoked_at: new Date(NOW - 2 * DAY).toISOString(),
  },
};

const sha = (id: string, v: string) => Array.from({ length: 64 }, (_, i) => "0123456789abcdef"[(id.charCodeAt(i % id.length) * 7 + v.charCodeAt(i % v.length) + i * 13) % 16]).join("");

const KEY_ID = "D3A1F07C59B2E846";
let indexUrl: string | null = "https://market.sealpilot.example/";
let trustedKeys: { name: string; key: string; key_id: string; added_at: string }[] = [];

const riskOf = (ps: Perm[]) => (ps.some((p) => p.risk === "high") ? "high" : ps.some((p) => p.risk === "medium") ? "medium" : "low");

const indexEntry = (e: Entry) => ({
  id: e.id,
  name: e.name,
  description: e.description,
  version: e.version,
  api: "1",
  kind: "wasm",
  category: e.category,
  license: "MIT",
  repository: `https://github.com/sealpilot-examples/${e.id.split(".")[1]}`,
  commit: e.commit,
  file: `${e.id}-${e.version}.spx`,
  url: `https://github.com/sealpilot/market/releases/download/${e.id}-v${e.version}/${e.id}-${e.version}.spx`,
  signature_url: `https://github.com/sealpilot/market/releases/download/${e.id}-v${e.version}/${e.id}-${e.version}.spx.minisig`,
  attestation_url: `https://github.com/sealpilot/market/releases/download/${e.id}-v${e.version}/${e.id}-${e.version}.spx.sigstore.json`,
  sha256: sha(e.id, e.version),
  size: e.size,
  permissions: e.permissions,
  risk: riskOf(e.permissions),
  published_at: new Date(NOW - e.published_days_ago * DAY).toISOString(),
});

const pkgInfo = (id: string, version: string, revoked: { reason: string; revoked_at: string } | null, previous: string | null) => ({
  signer: "SealPilot marketplace (demo)",
  signer_key_id: KEY_ID,
  official_key: true,
  sha256: sha(id, version),
  installed_at: new Date(NOW - 12 * DAY).toISOString(),
  attestation: { status: "verified", identity: "https://github.com/sealpilot/market/.github/workflows/release.yml@refs/heads/main" },
  revoked,
  previous,
});

const packaged = (e: Entry, version: string, perms: Perm[], enabled: boolean, revoked: { reason: string; revoked_at: string } | null): Plugin => ({
  id: e.id,
  name: e.name,
  description: e.description,
  version,
  kind: "wasm",
  trust: "reviewed",
  default_on: false,
  status: { state: enabled ? "active" : "stopped" },
  enabled,
  auto_disabled: false,
  failures: 0,
  last_error: null,
  permissions: perms,
  events: { listen: ["trade.closed@1"], emit: [], waterfall: [], answer: [] },
  llm: e.llm ? { purpose: e.llm } : null,
  inject: { required: ["trades"], optional: [] },
  config: null,
  secret_fields: [],
  config_schema: null,
  hook: null,
  extensions: { effects: enabled ? ["wasm"] : [], live_effects: enabled ? 1 : 0, live_tasks: 0, routes: 0, hooks: 0, handlers: 1, services: [], ui: perms.some((p) => p.permission === "ui:dashboard.card") ? ["dashboard.card"] : [], rpc: [], tables: [] },
  client: null,
  source: "package",
  package: pkgInfo(e.id, version, revoked, null),
});

const example = (id: string) => EXAMPLES.find((e) => e.id === id)!;
const WEEKLY_OLD: Perm[] = example("example.weekly-review").permissions.filter((p) => p.permission !== "notify:send");
plugins.push(packaged(example("example.weekly-review"), "1.0.0", WEEKLY_OLD, true, null));
plugins.push(packaged(example("example.copy-signals"), "0.2.0", example("example.copy-signals").permissions, false, REVOKED["example.copy-signals"]));

const installedVersion = (id: string) => (plugins.find((p) => p.id === id)?.version as string | undefined) ?? null;
const semverGt = (a: string, b: string) => {
  const x = a.split(".").map(Number);
  const y = b.split(".").map(Number);
  for (let i = 0; i < 3; i++) if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) > (y[i] ?? 0);
  return false;
};

function market() {
  if (!indexUrl) return { configured: false };
  // The server's answer while the official index cannot be fetched (its repository is private for now); the
  // example listing below only with ?market=preview.
  if (!demoMarketPreview())
    throw Object.assign(new DemoRefused("The SealPilot plugin marketplace is not public yet."), {
      status: 502,
      details: { code: "fetch", details: { reason: "not_public", index_url: indexUrl } },
    });
  return {
    configured: true,
    index_url: indexUrl,
    generated_at: new Date(NOW - DAY).toISOString(),
    signer: { name: "SealPilot marketplace (demo)", key_id: KEY_ID, official: true },
    plugins: EXAMPLES.map((e) => {
      const have = installedVersion(e.id);
      return {
        entry: indexEntry(e),
        tier: "reviewed",
        installed_version: have,
        update_available: have !== null && semverGt(e.version, have),
        revoked: REVOKED[e.id] ?? null,
      };
    }),
    categories: [...new Set(EXAMPLES.map((e) => e.category))].sort(),
    installed_revoked: plugins
      .filter((p) => (p.package as { revoked?: unknown } | undefined)?.revoked)
      .map((p) => ({ id: p.id, version: p.version, ...REVOKED[p.id] })),
    newly_revoked: [],
  };
}

const staged = new Map<string, { entry: Entry; source: string }>();

function stage(e: Entry, source: "market" | "upload") {
  if (REVOKED[e.id]) throw Object.assign(new DemoRefused(`revoked on ${REVOKED[e.id].revoked_at}: ${REVOKED[e.id].reason}`), { status: 422, details: { refused: "revoked", ...REVOKED[e.id] } });
  const have = plugins.find((p) => p.id === e.id);
  const token = `demo-${e.id}-${staged.size + 1}`;
  staged.set(token, { entry: e, source });
  const all = e.permissions.map((p) => p.permission);
  let upgrade = null;
  let required = all;
  if (have) {
    const old = new Set((have.permissions as Perm[]).map((p) => p.permission));
    const lines = e.permissions.map((p) => ({ change: old.has(p.permission) ? "unchanged" : "added", permission: p.permission, risk: p.risk, grants: "" }));
    required = lines.filter((l) => l.change === "added").map((l) => l.permission);
    upgrade = { from: have.version, widened: required.length > 0, diff: { lines, llm_purpose_changed: false } };
  }
  return {
    token,
    id: e.id,
    version: e.version,
    name: e.name,
    description: e.description,
    license: "MIT",
    repository: indexEntry(e).repository,
    sha256: sha(e.id, e.version),
    size: e.size,
    source,
    signer: { name: "SealPilot marketplace (demo)", key_id: KEY_ID, official: true },
    trust: "reviewed",
    world: "analyzer",
    permissions: e.permissions,
    risk: riskOf(e.permissions),
    llm: e.llm ? { purpose: e.llm } : null,
    warnings: [],
    attestation: { status: source === "market" ? "verified" : "none", identity: source === "market" ? "https://github.com/sealpilot/market/.github/workflows/release.yml@refs/heads/main" : undefined },
    upgrade,
    consent_required: required,
    expires_in_s: 900,
  };
}

function marketRoute(key: string, b: Record<string, unknown>): unknown {
  if (key === "GET /kernel/market") return market();
  if (key === "GET /kernel/installed") return { plugins: [], problems: {} };
  if (key === "GET /kernel/install/settings")
    return { index_url: indexUrl, trusted_keys: trustedKeys, official_keys: [{ name: "SealPilot marketplace (demo)", key_id: KEY_ID }], dev_mode: devMode };
  if (key === "PUT /kernel/install/index-url") {
    const url = String(b.url ?? "").trim();
    if (url && !url.startsWith("https://")) throw Object.assign(new DemoRefused("the index URL must be https"), { status: 400 });
    indexUrl = url ? (url.endsWith("/") ? url : `${url}/`) : null;
    return { index_url: indexUrl };
  }
  if (key === "POST /kernel/install/keys") {
    const k = String(b.key ?? "").trim();
    if (!/^RW[A-Za-z0-9+/=]{40,}$/.test(k.split("\n").pop() ?? "")) throw Object.assign(new DemoRefused("not a minisign public key"), { status: 400 });
    const id = "A1B2C3D4E5F6" + String(trustedKeys.length).padStart(4, "0");
    trustedKeys = [...trustedKeys, { name: String(b.name), key: k, key_id: id, added_at: new Date().toISOString() }];
    return { key_id: id };
  }
  let m = /^DELETE \/kernel\/install\/keys\/(.+)$/.exec(key);
  if (m) {
    trustedKeys = trustedKeys.filter((k) => k.key_id !== decodeURIComponent(m![1]));
    return { ok: true };
  }
  if (key === "POST /kernel/install/market") {
    const e = EXAMPLES.find((x) => x.id === b.id);
    if (!e) throw Object.assign(new DemoRefused("not in the index"), { status: 404 });
    return stage(e, "market");
  }
  if (key === "POST /kernel/install/upload") return stage(example("example.heatmap"), "upload");
  m = /^DELETE \/kernel\/install\/staged\/(.+)$/.exec(key);
  if (m) return { ok: staged.delete(decodeURIComponent(m[1])) };
  if (key === "POST /kernel/install/confirm") {
    const st = staged.get(String(b.token));
    if (!st) throw Object.assign(new DemoRefused("this install expired; start again"), { status: 404, details: { code: "expired" } });
    const s = stage(st.entry, st.source as "market" | "upload");
    staged.delete(s.token);
    const consent = new Set((b.consent as string[]) ?? []);
    const missing = s.consent_required.filter((p) => !consent.has(p));
    if (missing.length) throw Object.assign(new DemoRefused("every listed permission must be agreed to"), { status: 409, details: { code: "consent_required", details: { missing } } });
    staged.delete(String(b.token));
    const had = plugins.find((p) => p.id === st.entry.id);
    const p = packaged(st.entry, st.entry.version, st.entry.permissions, b.enable === true || had?.enabled === true, null);
    p.package = pkgInfo(st.entry.id, st.entry.version, null, had ? (had.version as string) : null);
    plugins = had ? plugins.map((x) => (x.id === p.id ? p : x)) : [...plugins, p];
    return { installed: { id: p.id, version: p.version }, plugin: p };
  }
  m = /^GET \/kernel\/plugins\/([^/]+)\/rollback$/.exec(key);
  if (m) {
    const p = find(decodeURIComponent(m[1]));
    const prev = (p.package as { previous: string | null }).previous;
    if (!prev) throw Object.assign(new DemoRefused("there is no previous version to go back to"), { status: 404 });
    return { from: p.version, to: prev, keep_through: 1, revert: [], irreversible: [] };
  }
  m = /^POST \/kernel\/plugins\/([^/]+)\/rollback$/.exec(key);
  if (m) {
    const p = find(decodeURIComponent(m[1]));
    const prev = (p.package as { previous: string | null }).previous;
    if (!prev) throw Object.assign(new DemoRefused("there is no previous version to go back to"), { status: 404 });
    const e = example(p.id);
    const back = packaged(e, prev, WEEKLY_OLD, p.enabled, null);
    back.package = pkgInfo(p.id, prev, null, p.version as string);
    put(back);
    return { installed: { id: p.id, version: prev }, plugin: back };
  }
  if (key === "GET /kernel/process") return { processes: [], registered: [], command_dir: "/app/data/plugins/process", dev_mode: devMode };
  if (key === "POST /kernel/process") throw Object.assign(new DemoRefused("process plugins cannot run in the demo"), { status: 400 });
  return undefined;
}

/** Returns undefined when the path is not a plugin route. */
export function pluginRoute(method: string, path: string, q: URLSearchParams, b: Record<string, unknown>, env: DemoEnv): unknown {
  const key = `${method} ${path}`;
  const mk = marketRoute(key, b ?? {});
  if (mk !== undefined) return mk;
  const own = /^\/p\/([^/]+)(\/.*)$/.exec(path);
  const demo = own && DEMOS.find((d) => d.id === own[1]);
  if (own && demo) {
    if (!plugins.some((p) => p.id === demo.id && p.enabled)) throw Object.assign(new DemoRefused("not found"), { status: 404 });
    const rpc = /^\/rpc\/(\w+)$/.exec(own[2]);
    const r = rpc && demo.feature && method === "POST" ? featureRpc(demo, rpc[1], b, env) : undefined;
    return r !== undefined ? r : demo.route?.(`${method} ${own[2]}`, q, b, env);
  }
  // The running rules engines (the server's rules::active_engines).
  if (key === "GET /rules/engines") return { active: plugins.filter((p) => p.enabled && p.id.startsWith("rules.")).map((p) => p.id) };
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
