// Where the app runs: an installed (home-screen) app or a browser tab, on which platform, and the browser's own
// install prompt when it offers one.

export type Platform = "ios" | "android" | "desktop";

export function platformOf(ua: string, maxTouchPoints = 0): Platform {
  // iPadOS reports itself as a Mac; it has touch.
  if (/iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && maxTouchPoints > 1)) return "ios";
  if (/Android/.test(ua)) return "android";
  return "desktop";
}

/** iOS version from the user agent as major × 100 + minor (16.4 → 1604); null elsewhere. Every iOS browser has it. */
export function iosVersion(ua: string): number | null {
  const m = /OS (\d+)[_.](\d+)/.exec(ua);
  if (m && /iPhone|iPad|iPod/.test(ua)) return Number(m[1]) * 100 + Number(m[2]);
  // iPadOS 13+ as a Mac: the Safari version follows the OS.
  const v = /Version\/(\d+)\.(\d+)/.exec(ua);
  return v && /Macintosh/.test(ua) ? Number(v[1]) * 100 + Number(v[2]) : null;
}

/** Web push on iOS needs 16.4 or later, and the app opened from the home screen. */
export const IOS_PUSH_MIN = 1604;

export type PushReadiness = "ok" | "ios-old" | "ios-browser" | "unsupported" | "insecure";

export function pushReadiness(o: { platform: Platform; iosVersion: number | null; standalone: boolean; secure: boolean; supported: boolean }): PushReadiness {
  if (!o.secure) return "insecure";
  if (o.platform === "ios") {
    if (o.iosVersion !== null && o.iosVersion < IOS_PUSH_MIN) return "ios-old";
    if (!o.standalone) return "ios-browser";
  }
  return o.supported ? "ok" : "unsupported";
}

/** Opened from the home screen (or as an installed desktop app). `?display=standalone` previews it in a tab. */
export function isStandalone(): boolean {
  if (typeof window === "undefined") return false;
  try {
    if (new URLSearchParams(window.location.search).get("display") === "standalone") return true;
  } catch {
    /* no URL */
  }
  return (
    window.matchMedia?.("(display-mode: standalone)").matches ||
    window.matchMedia?.("(display-mode: fullscreen)").matches ||
    (navigator as Navigator & { standalone?: boolean }).standalone === true
  );
}

export function currentPlatform(): Platform {
  return platformOf(navigator.userAgent, navigator.maxTouchPoints ?? 0);
}

// ---- beforeinstallprompt (Chrome, Edge, Android): kept until the person taps "Install" ----

type InstallPrompt = Event & { prompt(): Promise<void>; userChoice: Promise<{ outcome: "accepted" | "dismissed" }> };
let deferred: InstallPrompt | null = null;
let installed = false;
const listeners = new Set<() => void>();
const notify = () => listeners.forEach((l) => l());

export const installStore = {
  get: () => (installed ? "installed" : deferred ? "available" : "none") as "installed" | "available" | "none",
  subscribe(l: () => void) {
    listeners.add(l);
    return () => listeners.delete(l);
  },
};

export function captureInstallPrompt() {
  window.addEventListener("beforeinstallprompt", (e) => {
    // The browser's own mini-bar is held back; the app offers install in its settings instead.
    e.preventDefault();
    deferred = e as InstallPrompt;
    notify();
  });
  window.addEventListener("appinstalled", () => {
    deferred = null;
    installed = true;
    notify();
  });
}

/** Shows the browser's install dialog; resolves to whether the person accepted. */
export async function promptInstall(): Promise<boolean> {
  const p = deferred;
  if (!p) return false;
  deferred = null;
  notify();
  await p.prompt();
  const { outcome } = await p.userChoice;
  return outcome === "accepted";
}

/** Marks the page for the installed layout (bottom tabs, safe areas) before React draws anything. */
export function markDisplayMode() {
  const root = document.documentElement;
  const apply = () => root.classList.toggle("standalone", isStandalone());
  apply();
  window.matchMedia?.("(display-mode: standalone)").addEventListener?.("change", apply);
  root.classList.toggle("ios", currentPlatform() === "ios");
}
