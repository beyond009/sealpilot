import type { DialogAction, DialogOptions, ToastOptions } from "./types";

/** Normalised, size-limited ui options. Applied in the plugin's ctx and again by the host (trust boundary). */
export const LIMITS = {
  toastText: 300,
  dialogTitle: 120,
  dialogBody: 4000,
  dialogActions: 4,
  actionLabel: 40,
  url: 2048,
};

const str = (v: unknown, max: number): string => (typeof v === "string" ? v : v == null ? "" : String(v)).slice(0, max);
const ACTION_ID = /^[A-Za-z0-9_.-]{1,32}$/;

export function normalizeToast(input: unknown): ToastOptions {
  const o = typeof input === "string" ? { text: input } : input && typeof input === "object" ? (input as Record<string, unknown>) : {};
  const kind = o.kind === "ok" || o.kind === "warn" || o.kind === "error" ? o.kind : "info";
  const text = str(o.text, LIMITS.toastText).trim();
  if (!text) throw new TypeError("toast needs text");
  return { text, kind };
}

export function normalizeDialog(input: unknown): DialogOptions & { actions: DialogAction[] } {
  if (!input || typeof input !== "object") throw new TypeError("dialog needs options");
  const o = input as Record<string, unknown>;
  const title = str(o.title, LIMITS.dialogTitle).trim();
  if (!title) throw new TypeError("dialog needs a title");
  const body = str(o.body, LIMITS.dialogBody);
  const actions: DialogAction[] = [];
  if (Array.isArray(o.actions)) {
    for (const a of o.actions.slice(0, LIMITS.dialogActions)) {
      if (!a || typeof a !== "object") continue;
      const r = a as Record<string, unknown>;
      if (typeof r.id !== "string" || !ACTION_ID.test(r.id)) continue;
      const label = str(r.label, LIMITS.actionLabel).trim();
      if (!label) continue;
      const kind = r.kind === "secondary" || r.kind === "danger" ? r.kind : "primary";
      actions.push({ id: r.id, label, kind });
    }
  }
  if (actions.length === 0) actions.push({ id: "ok", label: "OK", kind: "primary" });
  return { title, body, actions };
}

/** Only absolute http(s) URLs without credentials. Returns the parsed URL. */
export function normalizeOpenUrl(input: unknown): URL {
  if (typeof input !== "string" || input.length > LIMITS.url) throw new TypeError("open needs a URL string");
  let u: URL;
  try {
    u = new URL(input);
  } catch {
    throw new TypeError("open needs an absolute URL");
  }
  if (u.protocol !== "https:" && u.protocol !== "http:") throw new TypeError(`open refuses ${u.protocol} URLs`);
  if (u.username || u.password) throw new TypeError("open refuses URLs with credentials");
  return u;
}
