// The page's side of the service worker: register it, notice a new build, follow a tapped notification.

import { applyUpdate, reloadOnTakeover, updateCheckDue, watchForUpdate, type WorkerLike } from "./update";

type UpdateState = { waiting: WorkerLike | null; build: string | null };
let state: UpdateState = { waiting: null, build: null };
const listeners = new Set<() => void>();
const set = (patch: Partial<UpdateState>) => {
  state = { ...state, ...patch };
  for (const l of listeners) l();
};

export const updateStore = {
  get: () => state,
  subscribe(l: () => void) {
    listeners.add(l);
    return () => listeners.delete(l);
  },
};

let asked = false;
let registration: ServiceWorkerRegistration | null = null;

/** The person tapped "Reload": the waiting build takes over and the page reloads once it has. */
export function reloadToUpdate() {
  if (!state.waiting) return window.location.reload();
  asked = true;
  applyUpdate(state.waiting);
}

/** Asks the server for a new worker now (the More page's "Check for updates"). Resolves to whether one is waiting. */
export async function checkForUpdate(): Promise<boolean> {
  if (!registration) return false;
  await registration.update().catch(() => {});
  // An install takes a moment; the store updates when it is done.
  return state.waiting !== null;
}

function askVersion(w: ServiceWorker | null) {
  if (!w) return;
  const ch = new MessageChannel();
  ch.port1.onmessage = (e) => {
    const b = (e.data as { build?: unknown })?.build;
    if (typeof b === "string") set({ build: b });
  };
  w.postMessage({ type: "GET_VERSION" }, [ch.port2]);
}

/** Drops the API answers kept for the offline view (on sign-out; the worker also does it on its own). */
export function clearOfflineData() {
  navigator.serviceWorker?.controller?.postMessage({ type: "CLEAR_API" });
}

/** The registration (once registered), for push. */
export async function swRegistration(): Promise<ServiceWorkerRegistration> {
  if (registration) return registration;
  registration = await navigator.serviceWorker.register("/sw.js");
  return registration;
}

export function startServiceWorker() {
  if (!("serviceWorker" in navigator) || !window.isSecureContext) return;
  const sw = navigator.serviceWorker;
  // A tapped notification: the open app follows the route without reloading.
  sw.addEventListener("message", (e) => {
    const m = e.data as { type?: string; url?: string };
    if (m?.type === "OPEN" && typeof m.url === "string" && m.url.startsWith("/#")) {
      const h = m.url.slice(1);
      if (window.location.hash !== h) window.location.hash = h;
    }
  });
  reloadOnTakeover(sw, () => asked, () => window.location.reload());
  const go = async () => {
    try {
      const reg = await swRegistration();
      watchForUpdate(reg, () => sw.controller !== null, (w) => set({ waiting: w }));
      await sw.ready;
      askVersion(sw.controller ?? reg.active);
      let last = Date.now();
      const check = (visible: boolean) => {
        if (!updateCheckDue(last, Date.now(), visible)) return;
        last = Date.now();
        void reg.update().catch(() => {});
      };
      document.addEventListener("visibilitychange", () => document.visibilityState === "visible" && check(true));
      setInterval(() => check(false), 60_000);
    } catch {
      /* no worker: the app works as a plain web page */
    }
  };
  if (document.readyState === "complete") void go();
  else window.addEventListener("load", () => void go(), { once: true });
}
