import type { DialogAction, DialogOptions, Dispose, ToastOptions } from "../types";

export interface DialogRequest {
  id: number;
  pluginId: string;
  pluginName: string;
  kind: "dialog" | "open";
  title: string;
  body: string;
  actions: DialogAction[];
  /** ui.open: the URL being confirmed. */
  url?: URL;
}

export interface ToastItem {
  id: number;
  pluginId: string;
  pluginName: string;
  text: string;
  kind: NonNullable<ToastOptions["kind"]>;
}

export interface HostUiState {
  dialogs: readonly DialogRequest[];
  toasts: readonly ToastItem[];
}

export interface HostUiOptions {
  toastMs?: number;
  /** Opens a confirmed URL; default window.open with noopener and noreferrer. */
  openWindow?: (url: string) => void;
  /** Strings for the open-link confirmation. */
  strings?: Partial<typeof DEFAULT_STRINGS>;
}

export const DEFAULT_STRINGS = {
  openTitle: "Open a link?",
  openBody: "This plugin wants to open a page on another site.",
  open: "Open",
  cancel: "Cancel",
  ok: "OK",
  from: "From plugin",
  /** Read to screen readers while a plugin's frame starts. */
  loading: "Loading {name}…",
  /** A frame that failed or never answered. */
  failed: "{name} failed to show this part.",
  retry: "Try again",
};

const MAX_PENDING_DIALOGS = 3;
const MAX_TOASTS_PER_PLUGIN = 3;

/**
 * Dialogs and toasts requested by plugins, rendered by the host (<HostOverlay/>), never inside a
 * plugin frame: they can exceed the frame and always name the plugin that asked.
 */
export class HostUi {
  private state: HostUiState = { dialogs: [], toasts: [] };
  private listeners = new Set<() => void>();
  private resolvers = new Map<number, (v: string | null) => void>();
  private timers = new Map<number, ReturnType<typeof setTimeout>>();
  private seq = 0;
  readonly strings: typeof DEFAULT_STRINGS;

  constructor(private readonly opts: HostUiOptions = {}) {
    this.strings = { ...DEFAULT_STRINGS, ...opts.strings };
  }

  /** The page's language changed: new wording for what the host draws (shown from the next render). */
  setStrings(s: Partial<typeof DEFAULT_STRINGS>) {
    Object.assign(this.strings, s);
  }

  get = (): HostUiState => this.state;
  subscribe = (l: () => void): Dispose => {
    this.listeners.add(l);
    return () => this.listeners.delete(l);
  };

  toast(pluginId: string, pluginName: string, t: ToastOptions) {
    const id = ++this.seq;
    const mine = this.state.toasts.filter((x) => x.pluginId === pluginId);
    let toasts = this.state.toasts;
    if (mine.length >= MAX_TOASTS_PER_PLUGIN) toasts = toasts.filter((x) => x !== mine[0]);
    this.update({ toasts: [...toasts, { id, pluginId, pluginName, text: t.text, kind: t.kind ?? "info" }] });
    this.timers.set(
      id,
      setTimeout(() => this.dismissToast(id), this.opts.toastMs ?? 5000),
    );
  }

  dismissToast(id: number) {
    clearTimeout(this.timers.get(id));
    this.timers.delete(id);
    this.update({ toasts: this.state.toasts.filter((t) => t.id !== id) });
  }

  dialog(pluginId: string, pluginName: string, d: DialogOptions & { actions: DialogAction[] }): Promise<string | null> {
    return this.enqueue({ pluginId, pluginName, kind: "dialog", title: d.title, body: d.body ?? "", actions: d.actions });
  }

  /** Confirms with the owner, showing the host name, then opens the URL. */
  async open(pluginId: string, pluginName: string, url: URL): Promise<boolean> {
    const s = this.strings;
    const choice = await this.enqueue({
      pluginId,
      pluginName,
      kind: "open",
      title: s.openTitle,
      body: s.openBody,
      url,
      actions: [
        { id: "cancel", label: s.cancel, kind: "secondary" },
        { id: "open", label: s.open, kind: "primary" },
      ],
    });
    if (choice !== "open") return false;
    (this.opts.openWindow ?? ((u: string) => window.open(u, "_blank", "noopener,noreferrer")))(url.href);
    return true;
  }

  resolve(dialogId: number, value: string | null) {
    const r = this.resolvers.get(dialogId);
    this.resolvers.delete(dialogId);
    this.update({ dialogs: this.state.dialogs.filter((d) => d.id !== dialogId) });
    r?.(value);
  }

  /** Drops a plugin's dialogs (resolved as dismissed) and toasts, e.g. when it is disabled. */
  dismissPlugin(pluginId: string) {
    for (const d of this.state.dialogs) if (d.pluginId === pluginId) this.resolve(d.id, null);
    for (const t of this.state.toasts) if (t.pluginId === pluginId) this.dismissToast(t.id);
  }

  private enqueue(req: Omit<DialogRequest, "id">): Promise<string | null> {
    const pending = this.state.dialogs.filter((d) => d.pluginId === req.pluginId).length;
    if (pending >= MAX_PENDING_DIALOGS) return Promise.reject(new Error("too many open dialogs"));
    const id = ++this.seq;
    return new Promise((resolve) => {
      this.resolvers.set(id, resolve);
      this.update({ dialogs: [...this.state.dialogs, { ...req, id }] });
    });
  }

  private update(p: Partial<HostUiState>) {
    this.state = { ...this.state, ...p };
    for (const l of [...this.listeners]) l();
  }
}
