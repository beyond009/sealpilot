// SealPilot's service worker. Built on its own by pwaPlugin (web/pwa-plugin.ts) into /sw.js, with the build id and
// the list of built files written in: a new build is a new worker, which waits until the page asks it to take over.
//
// - The app shell (index.html, hashed assets, icons) is precached: the installed app opens with no network.
// - API reads of Live, Dashboard and Trades go to the network first; with none, the last answer kept on this device
//   is shown, marked with when it was fetched (the page shows "offline, data from HH:MM", read-only).
// - Sign-in, keys, push devices, channels, plugins and hooks are never stored (cacheRules.ts).
// - Push messages are shown as notifications; a tap opens the trade, plan or alert they are about.

import { apiCacheKey, policyFor } from "./cacheRules";
import { CACHED_AT_HEADER, NETWORK_TIMEOUT_MS, OFFLINE_HEADER, dropsKept, keepable, offlineErrorBody, usableKept } from "./offline";
import { notificationBody, notificationUrl, type PushData } from "./notify";

declare const __BUILD_ID__: string;
declare const __PRECACHE__: string[];

// The worker's own globals, typed by hand: the app's tsconfig has the DOM library, not WebWorker.
type ExtendableEvent = Event & { waitUntil(p: Promise<unknown>): void };
type FetchEvent = ExtendableEvent & { request: Request; respondWith(r: Response | Promise<Response>): void };
type PushEvent = ExtendableEvent & { data: { json(): unknown; text(): string } | null };
type NotificationEvent = ExtendableEvent & { notification: Notification & { data?: { url?: string } } };
type MessageEvent2 = ExtendableEvent & { data: unknown; ports: readonly MessagePort[]; source: { postMessage(m: unknown): void } | null };
type WindowClient = { url: string; focused: boolean; focus(): Promise<WindowClient>; postMessage(m: unknown): void };
type Scope = {
  location: Location;
  registration: ServiceWorkerRegistration;
  clients: { matchAll(o: { type: "window"; includeUncontrolled: boolean }): Promise<WindowClient[]>; openWindow(url: string): Promise<WindowClient | null>; claim(): Promise<void> };
  skipWaiting(): Promise<void>;
  addEventListener(type: string, l: (e: never) => void): void;
};
const sw = self as unknown as Scope;

const BUILD = __BUILD_ID__;
const SHELL = `sealpilot-shell-${BUILD}`;
const API = "sealpilot-api-v1";
const ORIGIN = sw.location.origin;

sw.addEventListener("install", (e: ExtendableEvent) => {
  e.waitUntil(
    caches.open(SHELL).then((c) => c.addAll(__PRECACHE__.map((u) => new Request(u, { cache: "reload" })))),
  );
  // No skipWaiting here: a new build waits until the page offers the reload (or every tab is closed).
});

sw.addEventListener("activate", (e: ExtendableEvent) => {
  e.waitUntil(
    (async () => {
      for (const k of await caches.keys()) if (k.startsWith("sealpilot-shell-") && k !== SHELL) await caches.delete(k);
      await sw.clients.claim();
    })(),
  );
});

sw.addEventListener("message", (e: MessageEvent2) => {
  const m = (e.data ?? {}) as { type?: string };
  if (m.type === "SKIP_WAITING") void sw.skipWaiting();
  else if (m.type === "GET_VERSION") (e.ports[0] ?? e.source)?.postMessage({ type: "VERSION", build: BUILD });
  else if (m.type === "CLEAR_API") e.waitUntil(caches.delete(API));
});

sw.addEventListener("fetch", (e: FetchEvent) => {
  const req = e.request;
  const url = new URL(req.url);
  // Never intercept or buffer Server-Sent Events streams.
  if (
    req.headers.get("accept")?.includes("text/event-stream") ||
    url.pathname === "/api/live/stream" ||
    url.pathname === "/api/kernel/events"
  ) {
    return;
  }
  const policy = policyFor(url, req.method, ORIGIN, req.mode);
  if (policy === "shell") e.respondWith(shell(req));
  else if (policy === "navigate") e.respondWith(navigate(req));
  else if (policy === "api-fallback") e.respondWith(apiRead(req, url, e));
  else if (url.origin === ORIGIN && url.pathname.startsWith("/api/")) e.respondWith(apiOther(req, url));
  // Anything else goes to the network untouched.
});

async function shell(req: Request): Promise<Response> {
  const hit = await caches.match(req, { cacheName: SHELL });
  if (hit) return hit;
  const res = await fetch(req);
  if (res.ok) {
    const copy = res.clone();
    void caches.open(SHELL).then((c) => c.put(req, copy));
  }
  return res;
}

async function navigate(req: Request): Promise<Response> {
  try {
    return await fetch(req);
  } catch {
    // The app is one page: its shell opens offline and shows what is kept.
    const hit = (await caches.match("/index.html", { cacheName: SHELL })) ?? (await caches.match("/", { cacheName: SHELL }));
    return hit ?? offline(null);
  }
}

function offline(latest: number | null): Response {
  return new Response(JSON.stringify(offlineErrorBody(latest)), {
    status: 503,
    headers: { "content-type": "application/json", [OFFLINE_HEADER]: String(latest ?? 0), "cache-control": "no-store" },
  });
}

async function latestKept(): Promise<number | null> {
  const c = await caches.open(API);
  let best: number | null = null;
  for (const k of await c.keys()) {
    const r = await c.match(k);
    const at = Number(r?.headers.get(CACHED_AT_HEADER));
    if (Number.isFinite(at) && at > 0 && (best === null || at > best)) best = at;
  }
  return best;
}

async function keep(key: string, res: Response) {
  const body = await res.clone().arrayBuffer();
  const headers = new Headers(res.headers);
  headers.set(CACHED_AT_HEADER, String(Date.now()));
  const c = await caches.open(API);
  await c.put(key, new Response(body, { status: res.status, headers }));
}

async function kept(key: string): Promise<Response | null> {
  const c = await caches.open(API);
  const r = await c.match(key);
  if (!r) return null;
  const cachedAt = Number(r.headers.get(CACHED_AT_HEADER));
  if (!usableKept({ cachedAt, status: r.status }, Date.now())) {
    await c.delete(key);
    return null;
  }
  const headers = new Headers(r.headers);
  headers.set(OFFLINE_HEADER, String(cachedAt));
  headers.set("cache-control", "no-store");
  return new Response(await r.arrayBuffer(), { status: r.status, headers });
}

/** Network first; past NETWORK_TIMEOUT_MS or with no network, the kept answer (if any). */
async function apiRead(req: Request, url: URL, e: FetchEvent): Promise<Response> {
  const key = apiCacheKey(url);
  const net = fetch(req).then(async (res) => {
    if (dropsKept(res.status)) await caches.delete(API);
    else if (keepable(res.status, res.headers.get("content-type"))) await keep(key, res);
    return res;
  });
  // The network answer still refreshes the kept copy when it comes late.
  e.waitUntil(net.catch(() => undefined));
  const timer = new Promise<"timeout">((r) => setTimeout(() => r("timeout"), NETWORK_TIMEOUT_MS));
  try {
    const first = await Promise.race([net, timer]);
    if (first !== "timeout") return first;
    const old = await kept(key);
    return old ?? (await net);
  } catch {
    return (await kept(key)) ?? offline(await latestKept());
  }
}

/** Other API calls: never stored. Signing out drops what is kept; with no network the page gets a clear 503. */
async function apiOther(req: Request, url: URL): Promise<Response> {
  try {
    const res = await fetch(req);
    if ((url.pathname === "/api/logout" && res.ok) || dropsKept(res.status)) await caches.delete(API);
    return res;
  } catch {
    return offline(await latestKept());
  }
}

// ---- Push ----

sw.addEventListener("push", (e: PushEvent) => {
  let data: PushData = { title: "SealPilot", body: "" };
  try {
    data = { ...data, ...(e.data?.json() as PushData) };
  } catch {
    if (e.data) data.body = e.data.text();
  }
  const url = notificationUrl(data, ORIGIN);
  e.waitUntil(
    sw.registration.showNotification(typeof data.title === "string" && data.title ? data.title : "SealPilot", {
      body: notificationBody(data),
      icon: "/icon-192.png",
      badge: "/icons/badge-96.png",
      data: { url },
    }),
  );
});

sw.addEventListener("notificationclick", (e: NotificationEvent) => {
  e.notification.close();
  const url = e.notification.data?.url || "/#live";
  e.waitUntil(
    (async () => {
      const list = await sw.clients.matchAll({ type: "window", includeUncontrolled: true });
      const c = list.find((x) => x.focused) ?? list[0];
      if (c) {
        // The open app follows the route itself (no reload): it listens for OPEN (pwa/register.ts).
        c.postMessage({ type: "OPEN", url });
        await c.focus();
        return;
      }
      await sw.clients.openWindow(url);
    })(),
  );
});
