// What the Plugins page shows of a built-in plugin, read from its plugin.toml at build time (Node only).
//
//  - readManifest(toml): the fields the server's /api/kernel/plugins answer takes from the manifest: name,
//    description, version, default, the permissions with their risk (in the kernel's order), events, inject,
//    the model's purpose, UI slots and client rpc names.
//  - pluginManifests(root): virtual:sealpilot/plugin-manifests, every plugins/<dir>/plugin.toml as
//    { [dir]: PluginManifestInfo }. The demo build makes its Plugins-page entries from it, so the demo shows
//    what the manifests declare and cannot drift from them.
//
// The permission list mirrors crates/kernel (manifest.rs builds the strings, permissions.rs orders them as a
// BTreeSet<Permission> and gives the risk); manifests.test.ts holds the two together.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { parse } from "smol-toml";
import type { Plugin } from "vite";

type Localized = { zh: string; en: string };
export type Risk = "low" | "medium" | "high";

export interface PluginManifestInfo {
  id: string;
  name: Localized;
  description: Localized;
  version: string;
  default_on: boolean;
  /** As the server lists them: `{ permission, risk }` in the kernel's order. */
  permissions: { permission: string; risk: Risk }[];
  events: { listen: string[]; emit: string[]; waterfall: string[]; answer: string[] };
  inject: { required: string[]; optional: string[] };
  /** Why the plugin uses the model; null without llm:use. */
  llm: { purpose: Localized } | null;
  ui: string[];
  remote: string[];
}

/** The kernel's Permission variants, in declaration order (its derived Ord sorts by variant first). */
const ORDER = ["read", "write", "sign_exchange", "secrets_llm", "llm_use", "notify_send", "net", "route", "ui"] as const;

interface Perm {
  variant: (typeof ORDER)[number];
  /** The variant's fields as the derived Ord compares them. */
  keys: (string | string[] | null)[];
  text: string;
  risk: Risk;
}

const str = (v: unknown): string[] => (Array.isArray(v) ? v.map(String) : []);
const loc = (v: unknown): Localized => {
  const o = (v ?? {}) as Record<string, unknown>;
  return { zh: String(o.zh ?? ""), en: String(o.en ?? "") };
};

/** One permission string, as Permission::parse reads it. */
function perm(s: string): Perm {
  const [kind, ...restParts] = s.split(":");
  const rest = restParts.join(":");
  switch (kind) {
    case "read": {
      const m = /^([a-z_.]+)(?:\{accounts=\[(.*)\]\})?$/.exec(rest);
      if (!m) throw new Error(`permission \`${s}\``);
      const accounts = m[2] === undefined ? null : m[2].split(",").map((a) => a.trim().replace(/^"|"$/g, "")).filter(Boolean);
      const text = accounts ? `read:${m[1]}{accounts=[${accounts.join(",")}]}` : `read:${m[1]}`;
      return { variant: "read", keys: [m[1], accounts], text, risk: m[1] === "accounts.labels" ? "high" : "medium" };
    }
    case "write":
      return { variant: "write", keys: [rest], text: s, risk: rest === "rules" ? "high" : "medium" };
    case "secrets":
      if (rest === "sign:exchange") return { variant: "sign_exchange", keys: [], text: s, risk: "high" };
      if (rest === "llm") return { variant: "secrets_llm", keys: [], text: s, risk: "high" };
      break;
    case "llm":
      return { variant: "llm_use", keys: [], text: "llm:use", risk: "medium" };
    case "notify":
      return { variant: "notify_send", keys: [], text: "notify:send", risk: "low" };
    case "net":
      return { variant: "net", keys: [rest], text: s, risk: "high" };
    case "route":
      // RouteKind: Api < Hook.
      return { variant: "route", keys: [rest === "api" ? "0" : "1"], text: s, risk: rest === "hook" ? "high" : "medium" };
    case "ui":
      return { variant: "ui", keys: [rest], text: s, risk: "low" };
  }
  throw new Error(`permission \`${s}\`: unknown kind`);
}

/** Rust's derived Ord on the fields: strings bytewise (ASCII here), None before Some, vectors element-wise. */
function cmpKey(a: string | string[] | null, b: string | string[] | null): number {
  if (a === null || b === null) return a === b ? 0 : a === null ? -1 : 1;
  if (Array.isArray(a) && Array.isArray(b)) {
    for (let i = 0; i < Math.min(a.length, b.length); i++) {
      const c = cmpKey(a[i], b[i]);
      if (c) return c;
    }
    return a.length - b.length;
  }
  return a < b ? -1 : a > b ? 1 : 0;
}

function cmp(a: Perm, b: Perm): number {
  const v = ORDER.indexOf(a.variant) - ORDER.indexOf(b.variant);
  if (v) return v;
  for (let i = 0; i < a.keys.length; i++) {
    const c = cmpKey(a.keys[i], b.keys[i]);
    if (c) return c;
  }
  return 0;
}

/** The Plugins-page fields of one plugin.toml. */
export function readManifest(toml: string): PluginManifestInfo {
  const raw = parse(toml) as Record<string, unknown>;
  const t = (k: string) => (raw[k] ?? {}) as Record<string, unknown>;
  const p = t("permissions");
  const strings: string[] = [
    ...str(p.read).map((o) => `read:${o}`),
    ...str(p.write).map((o) => `write:${o}`),
    ...str(p.secrets).map((o) => `secrets:${o}`),
    ...str(p.net).map((o) => `net:${o}`),
    ...str(p.routes).map((o) => `route:${o}`),
    ...str(p.ui).map((o) => `ui:${o}`),
  ];
  const llm = p.llm as boolean | { use?: boolean; purpose?: unknown } | undefined;
  const useLlm = typeof llm === "object" ? llm.use === true : llm === true;
  if (useLlm) strings.push("llm:use");
  if (p.notify === true) strings.push("notify:send");
  const perms: Perm[] = [];
  for (const s of strings.map(perm).sort(cmp)) {
    if (!perms.length || cmp(perms[perms.length - 1], s) !== 0) perms.push(s);
  }
  const ev = t("events");
  const inject = t("inject");
  return {
    id: String(raw.id),
    name: loc(raw.name),
    description: loc(raw.description),
    version: String(raw.version ?? ""),
    default_on: raw.default === "on",
    permissions: perms.map((x) => ({ permission: x.text, risk: x.risk })),
    events: { listen: str(ev.listen), emit: str(ev.emit), waterfall: str(ev.waterfall), answer: str(ev.answer) },
    inject: { required: str(inject.required), optional: str(inject.optional) },
    llm: useLlm ? { purpose: loc(typeof llm === "object" ? llm.purpose : undefined) } : null,
    ui: str(p.ui),
    remote: str(t("client").remote),
  };
}

/** Every plugins/<dir>/plugin.toml under root, by folder name. */
export function readManifests(root: string): Record<string, PluginManifestInfo> {
  const out: Record<string, PluginManifestInfo> = {};
  if (!existsSync(root)) return out;
  for (const dir of readdirSync(root).sort()) {
    const file = resolve(root, dir, "plugin.toml");
    if (existsSync(file)) out[dir] = readManifest(readFileSync(file, "utf8"));
  }
  return out;
}

const VIRTUAL = "virtual:sealpilot/plugin-manifests";

/** Serves virtual:sealpilot/plugin-manifests from the manifests under root; a manifest edit reloads it. */
export function pluginManifests(root: string): Plugin {
  const resolved = "\0" + VIRTUAL;
  return {
    name: "sealpilot-plugin-manifests",
    resolveId: (id) => (id === VIRTUAL ? resolved : undefined),
    load(id) {
      if (id !== resolved) return undefined;
      if (existsSync(root)) {
        for (const dir of readdirSync(root)) {
          const file = resolve(root, dir, "plugin.toml");
          if (existsSync(file)) this.addWatchFile(file);
        }
      }
      return `export default ${JSON.stringify(readManifests(root))};`;
    },
  };
}
