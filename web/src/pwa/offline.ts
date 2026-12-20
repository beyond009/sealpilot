// The offline view: what the service worker answers with when the network is gone, and how the page learns that
// what it shows is old. Pure parts first (tested in offline.test.ts), then the page's small store.

/** Set by the worker on an answer it took from the cache: when that answer was fetched (ms since the epoch). */
export const OFFLINE_HEADER = "x-sealpilot-offline";
/** Kept on each cached answer: when it was fetched. */
export const CACHED_AT_HEADER = "x-sealpilot-cached-at";

/** Kept answers older than this are not shown: a week-old position list is worse than none. */
export const MAX_OFFLINE_AGE_MS = 3 * 24 * 3600_000;
/** How long an offline-capable read waits for the network before the kept answer is shown instead. */
export const NETWORK_TIMEOUT_MS = 6_000;

export type Kept = { cachedAt: number; status: number };

/**
 * Whether a kept answer may stand in for the network: only a successful one, fetched within MAX_OFFLINE_AGE_MS
 * (and not "from the future", a clock that jumped back).
 */
export function usableKept(kept: Kept | undefined, now: number, maxAge = MAX_OFFLINE_AGE_MS): boolean {
  if (!kept || !Number.isFinite(kept.cachedAt)) return false;
  if (kept.status < 200 || kept.status > 299) return false;
  const age = now - kept.cachedAt;
  return age >= 0 && age <= maxAge;
}

/** Whether a network answer may be kept for the offline view: a 2xx JSON answer that the server did not refuse. */
export function keepable(status: number, contentType: string | null): boolean {
  return status >= 200 && status <= 299 && /^application\/json\b/i.test(contentType ?? "");
}

/** A signed-out (401) or refused (403) answer: what is kept on this device is dropped with it. */
export function dropsKept(status: number): boolean {
  return status === 401 || status === 403;
}

/** What the worker answers with when the network failed and nothing usable is kept. */
export function offlineErrorBody(latestCachedAt: number | null): { error: string; offline: true; cached_at: number | null } {
  return { error: "offline", offline: true, cached_at: latestCachedAt };
}

/** "14:05" today, "12-18 14:05" another day: in the page's own clock. */
export function offlineTime(ms: number, now = Date.now()): string {
  const d = new Date(ms);
  const n = new Date(now);
  const pad = (x: number) => String(x).padStart(2, "0");
  const hm = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  const same = d.getFullYear() === n.getFullYear() && d.getMonth() === n.getMonth() && d.getDate() === n.getDate();
  return same ? hm : `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${hm}`;
}

// ---- The page's store: "the data on screen came from the cache, fetched at …" ----

export type OfflineState = { offline: false } | { offline: true; since: number };

let state: OfflineState = { offline: false };
const listeners = new Set<() => void>();

function set(next: OfflineState) {
  if (next.offline === state.offline && (!next.offline || (state.offline && state.since === next.since))) return;
  state = next;
  for (const l of listeners) l();
}

export const offlineStore = {
  get: (): OfflineState => state,
  subscribe(l: () => void): () => void {
    listeners.add(l);
    return () => listeners.delete(l);
  },
  /** For tests. */
  reset() {
    state = { offline: false };
  },
};

/**
 * Called for every API answer the page gets. One from the cache (OFFLINE_HEADER) puts the page in the offline view
 * with the oldest time on screen; a live answer from the server takes it out.
 */
export function noteApiAnswer(header: string | null) {
  if (header !== null) {
    // 0: the worker had nothing kept for this request (since 0 = no time to show yet).
    const at = Number(header);
    const known = Number.isFinite(at) && at > 0 ? at : 0;
    const prev = state.offline ? state.since : 0;
    set({ offline: true, since: prev && known ? Math.min(prev, known) : prev || known });
    return;
  }
  // Any answer without the header came from the server: it is reachable again.
  set({ offline: false });
}

/** A request that never reached anything (fetch threw): offline, with nothing newer to show. */
export function noteNetworkFailure() {
  if (!state.offline) set({ offline: true, since: 0 });
}
