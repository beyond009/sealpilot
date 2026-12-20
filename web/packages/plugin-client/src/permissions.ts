import { PermissionError, SLOTS_V1, type ClientManifest } from "./types";

export const PLUGIN_ID_RE = /^[a-z0-9]+(\.[a-z0-9-]+)+$/;
const METHOD_RE = /^[A-Za-z][A-Za-z0-9_-]*(\.[A-Za-z][A-Za-z0-9_-]*)*$/;
const SLOT_KEY_RE = /^[A-Za-z0-9_.-]{1,64}$/;
const EVENT_RE = /^([a-z][a-z0-9_]*(?:\.[a-z][a-z0-9_]*)*)(?:@([1-9][0-9]{0,3}))?$/;

/** Id prefixes reserved for official plugins (RFC 0001 §4). Only these may run in the page. */
export const OFFICIAL_PREFIXES = ["sealpilot.", "exchange.", "llm.", "notify.", "rules.", "ai.", "journal.", "kernel.", "health.", "mcp.", "sync.", "trial.", "bench.", "import.", "export."];

export const isValidPluginId = (id: unknown): id is string => typeof id === "string" && id.length <= 64 && PLUGIN_ID_RE.test(id);
export const isOfficialId = (id: string) => OFFICIAL_PREFIXES.some((p) => id.startsWith(p));
export const isValidMethod = (m: unknown): m is string => typeof m === "string" && m.length <= 64 && METHOD_RE.test(m);
export const isValidSlotKey = (k: unknown): k is string => typeof k === "string" && SLOT_KEY_RE.test(k);

export interface EventRef {
  name: string;
  version: number | null;
}

export function parseEvent(s: unknown): EventRef | null {
  if (typeof s !== "string" || s.length > 80) return null;
  const m = EVENT_RE.exec(s);
  if (!m) return null;
  return { name: m[1], version: m[2] ? Number(m[2]) : null };
}

/**
 * The plugin's own rpc path. Only plugin ids and method names that cannot leave the
 * /api/p/<id>/rpc/ prefix are accepted (no slashes, no "..", no encoded characters).
 */
export function rpcPath(pluginId: string, method: string): string {
  if (!isValidPluginId(pluginId)) throw new PermissionError(`invalid plugin id: ${String(pluginId)}`);
  if (!isValidMethod(method)) throw new PermissionError(`invalid rpc method name: ${String(method)}`);
  const path = `/api/p/${pluginId}/rpc/${method}`;
  // Belt and braces: resolve it like the browser will and make sure it stays under the prefix.
  const resolved = new URL(path, "http://h").pathname;
  if (resolved !== path || !resolved.startsWith(`/api/p/${pluginId}/`)) throw new PermissionError(`rpc path escapes its prefix: ${method}`);
  return path;
}

/** What the manifest grants; every check throws PermissionError. Used by the in-page ctx, the guest ctx and the bridge. */
export class Grants {
  readonly id: string;
  private readonly slots: Set<string>;
  private readonly listen: Map<string, number | null>;
  private readonly methods: Set<string>;

  constructor(readonly manifest: ClientManifest) {
    if (!isValidPluginId(manifest.id)) throw new PermissionError(`invalid plugin id: ${String(manifest.id)}`);
    this.id = manifest.id;
    this.slots = new Set((manifest.permissions?.ui ?? []).filter((s) => (SLOTS_V1 as readonly string[]).includes(s)));
    this.listen = new Map();
    for (const e of manifest.events?.listen ?? []) {
      const ref = parseEvent(e);
      if (ref) this.listen.set(ref.name, ref.version);
    }
    this.methods = new Set((manifest.client?.remote ?? []).filter(isValidMethod));
  }

  slot(name: unknown, key?: unknown): void {
    if (typeof name !== "string" || !(SLOTS_V1 as readonly string[]).includes(name)) throw new PermissionError(`unknown slot: ${String(name)}`);
    if (!this.slots.has(name)) throw new PermissionError(`${this.id} has no ui:${name} permission`);
    if (key !== undefined && !isValidSlotKey(key)) throw new PermissionError(`invalid slot key: ${String(key)}`);
  }

  /** Resolves a subscription to the granted name and version. */
  event(sub: unknown): EventRef & { version: number | null } {
    const ref = parseEvent(sub);
    if (!ref) throw new PermissionError(`invalid event name: ${String(sub)}`);
    if (!this.listen.has(ref.name)) throw new PermissionError(`${this.id} does not listen to ${ref.name}`);
    const granted = this.listen.get(ref.name) ?? null;
    if (ref.version != null && granted != null && ref.version !== granted)
      throw new PermissionError(`${this.id} listens to ${ref.name}@${granted}, not @${ref.version}`);
    return { name: ref.name, version: ref.version ?? granted };
  }

  remote(method: unknown): string {
    if (!isValidMethod(method)) throw new PermissionError(`invalid rpc method name: ${String(method)}`);
    if (!this.methods.has(method)) throw new PermissionError(`${this.id} does not list rpc method ${method}`);
    return rpcPath(this.id, method);
  }
}

/** Does a kernel event type ("trade.closed@1") match a resolved subscription? */
export function eventMatches(sub: EventRef, type: string): boolean {
  const ref = parseEvent(type);
  if (!ref || ref.name !== sub.name) return false;
  return sub.version == null || ref.version == null || ref.version === sub.version;
}
