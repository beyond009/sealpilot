import type { ComponentType } from "react";

export type Lang = "zh" | "en";
export type Theme = "light" | "dark";
export type Dispose = () => void;

/** UI slots v1 (RFC 0001 §8). */
export const SLOTS_V1 = [
  "nav.page",
  "ai.tab",
  "dashboard.card",
  "trade.panel",
  "live.banner",
  "live.action",
  "live.position",
  "live.section",
  "settings.section",
  "plugins.detail.section",
  "plugins.detail.badge",
  "alert.action",
  // Sections of the trial page (sealpilot.trial renders it; sealpilot.bench fills it).
  "trial.section",
  "accounts.exchange",
] as const;
export type SlotName = (typeof SLOTS_V1)[number];

/**
 * The part of plugin.toml the browser runtime needs. The host gets it from the kernel
 * (GET /api/kernel/plugins, later); it is never taken from the plugin bundle itself.
 */
export interface ClientManifest {
  id: string;
  name?: string | Partial<Record<Lang, string>>;
  version?: string;
  /** Run the browser part in a sandboxed iframe. Forced on for ids outside the official prefixes. */
  sandbox?: boolean;
  permissions?: {
    /** `ui = [...]`: slots the plugin may contribute to. */
    ui?: string[];
  };
  events?: {
    /** `listen = ["trade.closed@1"]`: kernel events the plugin may receive. */
    listen?: string[];
  };
  client?: {
    /** `[client] remote = [...]`: rpc methods of the plugin's own backend, /api/p/<id>/rpc/<method>. */
    remote?: string[];
  };
}

export type I18nBundles = Partial<Record<Lang, Record<string, string>>>;

export interface SlotSpec {
  name: string;
  /** Unique within (plugin, slot). Letters, digits, `_`, `-`, `.`; at most 64 characters. */
  key: string;
  /** Lower comes first. Ties are broken by plugin id, then key. Default 100. */
  order?: number;
}

export interface KernelEvent<P = unknown> {
  /** Full type with version, e.g. "trade.closed@1". */
  type: string;
  name: string;
  version: number;
  seq?: number;
  ts?: number;
  payload: P;
  /**
   * Set by the kernel's stream: the plugins that may receive this event (their manifest listens to it and
   * their grants cover its account). The host delivers it to those plugins only and strips the list.
   */
  to?: string[];
}

export interface ToastOptions {
  text: string;
  kind?: "info" | "ok" | "warn" | "error";
}

export interface DialogAction {
  id: string;
  label: string;
  kind?: "primary" | "secondary" | "danger";
}

export interface DialogOptions {
  title: string;
  /** Plain text. Blank lines start new paragraphs. No markup is interpreted. */
  body?: string;
  /** Default: a single "OK". */
  actions?: DialogAction[];
}

export interface PluginCtx {
  readonly id: string;
  readonly lang: Lang;
  readonly theme: Theme;
  /** Looks the key up in the plugin's own bundle for the current language, then English, then returns the key. */
  t(key: string, vars?: Record<string, string | number>): string;
  slots: {
    register<P = Record<string, unknown>>(spec: SlotSpec, component: ComponentType<P>): Dispose;
  };
  remote: {
    /** POST /api/p/<id>/rpc/<method> with JSON args; resolves to the JSON reply. */
    call<T = unknown>(method: string, args?: unknown): Promise<T>;
  };
  /** Subscribes to a kernel event listed in the manifest. "trade.closed" means the version the manifest lists. */
  on<P = unknown>(event: string, handler: (payload: P, event: KernelEvent<P>) => void): Dispose;
  ui: {
    toast(opts: ToastOptions | string): void;
    /** Resolves to the chosen action id, or null when dismissed. Rendered by the host, outside any frame. */
    dialog(opts: DialogOptions): Promise<string | null>;
    /** Asks the owner to confirm (showing the domain), then opens the http(s) URL in a new tab. */
    open(url: string): Promise<boolean>;
  };
  /** Runs start now and stop(value) when the plugin is disabled (LIFO). The returned function undoes it early. */
  effect<T>(start: () => T | Promise<T>, stop: (value: T) => void): Dispose;
  /** Marks cached useRemote results stale: matches a cache key or a method name. */
  invalidate(key: string): void;
}

export interface PluginDefinition {
  id: string;
  /** Kernel services the plugin's browser part needs; the host waits for them before apply. */
  inject?: string[];
  i18n?: I18nBundles;
  apply(ctx: PluginCtx): void | Promise<void>;
}

export class PermissionError extends Error {
  readonly code = "denied";
  constructor(message: string) {
    super(message);
    this.name = "PermissionError";
  }
}
