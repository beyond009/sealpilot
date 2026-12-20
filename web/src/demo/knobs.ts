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

/** `?market=notpublic`: the Market tab as the app shows it while the official marketplace is not public yet. */
export function demoMarketNotPublic(): boolean {
  return new URLSearchParams(window.location.search).get("market") === "notpublic";
}
