// Where a tapped notification opens. Pure: used by the service worker and tested in notify.test.ts.

export type PushData = { title?: unknown; body?: unknown; url?: unknown };

/** Pages a notification may open: the app's own hash routes, nothing else. */
const ROUTE = /^#(live|trades|dashboard|ai|channels|rules|accounts|plugins|more)(\/[\w%.:-]+)*$/;

/** Alerts (a broken rule) have no link of their own: they open the alert log on Live. */
export const ALERTS_ROUTE = "/#live/alerts";

function hashOf(s: string, origin: string): string | null {
  let u: URL;
  try {
    u = new URL(s, origin + "/");
  } catch {
    return null;
  }
  // Only the route (the hash) is used, opened on this origin: a link written with another address of the same
  // server still lands on the right page, and nothing can send the app elsewhere.
  if (u.protocol !== "http:" && u.protocol !== "https:") return null;
  return ROUTE.test(u.hash) ? u.hash : null;
}

/**
 * The address to open: the payload's `url` (a path or a link into this app), else the first link to this app in the
 * text (trade notes, position plans), else the alert log. Only the app's own routes, on this origin; anything
 * else (a script URL, an unknown page) falls back to the alert log.
 */
export function notificationUrl(data: PushData, origin: string): string {
  if (typeof data.url === "string") {
    const h = hashOf(data.url, origin);
    if (h) return "/" + h;
  }
  const body = typeof data.body === "string" ? data.body : "";
  for (const m of body.matchAll(/https?:\/\/\S+/g)) {
    const h = hashOf(m[0], origin);
    if (h) return "/" + h;
  }
  return ALERTS_ROUTE;
}

/** The text shown: without the trailing link line (the tap opens it), never empty. */
export function notificationBody(data: PushData): string {
  const body = typeof data.body === "string" ? data.body : "";
  const trimmed = body.replace(/\n?https?:\/\/\S+\s*$/, "").trim();
  return trimmed || body;
}
