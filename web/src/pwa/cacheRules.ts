// What the service worker does with each request. Pure, so the rules are tested without a worker (cacheRules.test.ts).
//
// - "shell": the app's own built files (index.html, hashed assets, icons): precached, served from the cache.
// - "navigate": a page load: the network first, the cached index.html when there is none (the app is one page).
// - "api-fallback": a read the Live, Dashboard and Trades pages make: the network first; with no network, the last
//   answer kept on this device, marked as offline data.
// - "network": everything else, never stored: other API calls, sign-in, keys, push, plugins, hooks, other origins.

export type Policy = "shell" | "navigate" | "api-fallback" | "network";

/** Paths whose answers are never written to the cache, whatever else matches. Checked first. */
export const NEVER_CACHE: readonly RegExp[] = [
  // Sign-in and the session: who is signed in is never answered from a cache.
  /^\/api\/(session|login|logout|setup)(\/|$)/,
  // Push devices (endpoints are capabilities), alert channels (tokens, webhooks), the AI provider (its key).
  /^\/api\/(push|channels)(\/|$)/,
  /^\/api\/kernel(\/|$)/,
  /^\/api\/ai(\/|$)/,
  /^\/api\/health\/token(\/|$)/,
  // Anything that names a secret, wherever it sits.
  /(^|\/)(keys?|secrets?|tokens?|password|vapid|credentials?|api-key|seal(ed)?)(\/|$|\?)/i,
  // Outside the API: the MCP connector, webhooks and plugin bundles (served only while a plugin is on).
  /^\/(mcp|hook|plugins)(\/|$)/,
  // The worker itself and the version file are always fetched fresh.
  /^\/(sw\.js|version\.json)$/,
];

/** API reads kept for the offline view: Live (positions, alerts), Dashboard, Trades (and a trade's fills), accounts. */
export const OFFLINE_READS: readonly RegExp[] = [
  /^\/api\/live$/,
  /^\/api\/alerts$/,
  /^\/api\/dashboard$/,
  /^\/api\/trips$/,
  /^\/api\/trade\/fills$/,
  /^\/api\/accounts$/,
];

/** Built files the app shell needs; anything else under the origin (splash images, screenshots) is fetched as usual. */
export function isShellPath(path: string): boolean {
  return (
    path === "/" ||
    path === "/index.html" ||
    path.startsWith("/assets/") ||
    path.startsWith("/exchanges/") ||
    /^\/(favicon\.(svg|ico)|logo\.svg|apple-touch-icon\.png|icon-(192|512|maskable-512)\.png|site\.webmanifest)$/.test(path) ||
    /^\/icons\/[\w.-]+\.png$/.test(path)
  );
}

export function neverCached(path: string): boolean {
  return NEVER_CACHE.some((r) => r.test(path));
}

export function policyFor(url: URL, method: string, origin: string, mode?: string): Policy {
  if (url.origin !== origin) return "network";
  if (method !== "GET") return "network";
  const path = url.pathname;
  if (neverCached(path)) return "network";
  if (path.startsWith("/api/")) return OFFLINE_READS.some((r) => r.test(path)) ? "api-fallback" : "network";
  if (mode === "navigate") return "navigate";
  return isShellPath(path) ? "shell" : "network";
}

/** The cache key for an API read: path and query, without the origin (the same account view, the same entry). */
export function apiCacheKey(url: URL): string {
  return url.pathname + url.search;
}
