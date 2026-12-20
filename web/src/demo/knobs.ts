// The demo build's knobs for seeing loading states (read by the mock API and the plugin host; other builds
// never call these). ?slow=1 adds 800 ms to every answer (?slow=<ms> another amount), kept for the tab;
// ?fail=<path prefix> fails those API requests; ?failbundle=<plugin id> fails that plugin's bundle.
export function demoSlowMs(): number {
  const q = new URLSearchParams(window.location.search).get("slow");
  if (q !== null) sessionStorage.setItem("sealpilot.demoSlow", q);
  const v = q ?? sessionStorage.getItem("sealpilot.demoSlow");
  if (!v || v === "0") return 0;
  const n = Number(v);
  return n > 1 ? Math.min(n, 10_000) : 800;
}

export function demoFailPrefix(): string | null {
  return new URLSearchParams(window.location.search).get("fail");
}

export function demoFailBundle(): string | null {
  return new URLSearchParams(window.location.search).get("failbundle");
}

/** ?stalled=1: the watchdog reports stalled monitoring (the sidebar pill turns red); ?stalled=stream: a stream down. */
export function demoStalled(): "monitor" | "stream" | null {
  const v = new URLSearchParams(window.location.search).get("stalled");
  return v === "stream" ? "stream" : v ? "monitor" : null;
}

/**
 * The Market tab shows what the app shows today: the official marketplace is not public yet (also `?market=notpublic`).
 * `?market=preview` lists the demo's example plugins instead, to show what browsing and installing will look like.
 */
export function demoMarketPreview(): boolean {
  return new URLSearchParams(window.location.search).get("market") === "preview";
}

/**
 * ?offline=1 shows the installed app's offline view: reads answer as if from the device's cache, fetched 25 minutes
 * ago (?offline=<minutes> another age), and changes are refused as they would be with no network. Kept for the tab.
 */
export function demoOfflineSince(): number | null {
  const q = new URLSearchParams(window.location.search).get("offline");
  if (q !== null) sessionStorage.setItem("sealpilot.demoOffline", q);
  const v = q ?? sessionStorage.getItem("sealpilot.demoOffline");
  if (!v || v === "0") return null;
  const min = Number(v) > 1 ? Math.min(Number(v), 60 * 24 * 3) : 25;
  return Date.now() - min * 60_000;
}
