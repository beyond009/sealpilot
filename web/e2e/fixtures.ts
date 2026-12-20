// The fixtures every spec uses: the page's language, a guard that fails a test on any console error or uncaught
// exception, and helpers for "the page has settled", layout shift and horizontal overflow.
import { test as base, expect, type Page } from "@playwright/test";

export type Lang = "en" | "zh";

/** The demo's "now" (web/src/demo/data.ts NOW is 2026-12-18 09:30 UTC): ten minutes after it. */
export const DEMO_NOW = Date.UTC(2026, 11, 18, 9, 40);

export const PAGES = ["live", "rules", "channels", "dashboard", "trades", "trial", "ai", "accounts", "plugins"] as const;
export type PageId = (typeof PAGES)[number];

type Options = {
  /** The UI language, stored where the language switch keeps it before the app starts. */
  lang: Lang;
  /** Console errors (text patterns) a test expects; any other one fails it. */
  allowConsole: RegExp[];
  /** Start the demo's clock at DEMO_NOW and fix its random numbers (the demo target only). */
  frozen: boolean;
  /** With `frozen`: the clock does not move at all (timers still run), for screenshots. */
  fixedTime: boolean;
};

type Fixtures = { consoleErrors: string[] };

export const test = base.extend<Options & Fixtures>({
  lang: ["en", { option: true }],
  allowConsole: [[], { option: true }],
  frozen: [false, { option: true }],
  fixedTime: [false, { option: true }],
  consoleErrors: [async ({ page, allowConsole }, use, info) => {
    const errors: string[] = [];
    page.on("console", (m) => {
      if (m.type() !== "error") return;
      const text = m.text();
      if (!allowConsole.some((r) => r.test(text))) errors.push(`console.error: ${text}`);
    });
    page.on("pageerror", (e) => errors.push(`uncaught: ${e.message}`));
    await use(errors);
    if (info.status === info.expectedStatus) expect(errors, "console errors / uncaught exceptions").toEqual([]);
  }, { auto: true }],
  page: async ({ page, lang, frozen, fixedTime }, use) => {
    await page.addInitScript((l) => {
      // Only the tab's first load: a test that switches the language keeps its choice over a reload.
      if (sessionStorage.getItem("e2e.lang")) return;
      sessionStorage.setItem("e2e.lang", "1");
      localStorage.setItem("sealpilot.lang", l);
    }, lang);
    if (frozen) {
      if (fixedTime) await page.clock.setFixedTime(DEMO_NOW);
      else await page.clock.install({ time: DEMO_NOW });
      await page.addInitScript(() => {
        // mulberry32: the same "random" numbers on every run.
        let seed = 42;
        Math.random = () => {
          seed = (seed + 0x6d2b79f5) | 0;
          let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
          t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
          return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
        };
      });
    }
    await use(page);
  },
});

export { expect };

/** Open a top-level page by its address (#live, #rules, ...) and wait for it to settle. */
export async function open(page: Page, id: PageId | string, query = "") {
  await page.goto(`/${query}#${id}`);
  await settle(page);
}

/** The shell is up and the page has no skeletons or loading rows left. */
export async function settle(page: Page) {
  // Generous: a loaded machine (parallel workers, a shared CI runner) can hold a page's first answers for seconds.
  const timeout = 20_000;
  await expect(page.locator("main.page")).toBeVisible({ timeout });
  await expect(page.locator("main.page .sp-skel")).toHaveCount(0, { timeout });
  await expect(page.locator("main.page [aria-busy='true']:not(.chat-msg)")).toHaveCount(0, { timeout });
}

/** Start recording layout shifts (call before the page loads). */
export async function recordLayoutShift(page: Page) {
  await page.addInitScript(() => {
    const w = window as unknown as { __cls: number; __shifts: { value: number; sources: string[] }[] };
    w.__cls = 0;
    w.__shifts = [];
    new PerformanceObserver((list) => {
      for (const e of list.getEntries() as unknown as { value: number; hadRecentInput: boolean; sources?: { node?: Node }[] }[]) {
        if (e.hadRecentInput) continue;
        w.__cls += e.value;
        w.__shifts.push({
          value: e.value,
          sources: (e.sources ?? []).map((s) => {
            const n = s.node as Element | undefined;
            return n?.nodeType === 1 ? `${n.tagName.toLowerCase()}.${[...n.classList].join(".")}` : String(n?.nodeName ?? "?");
          }),
        });
      }
    }).observe({ type: "layout-shift", buffered: true });
  });
}

/** The cumulative layout shift so far, with the shifts that made it up. */
export async function layoutShift(page: Page): Promise<{ cls: number; shifts: { value: number; sources: string[] }[] }> {
  return page.evaluate(() => {
    const w = window as unknown as { __cls: number; __shifts: { value: number; sources: string[] }[] };
    return { cls: w.__cls, shifts: w.__shifts };
  });
}

/** How far the page scrolls sideways (0 when it fits). */
export async function horizontalOverflow(page: Page): Promise<{ px: number; culprits: string[] }> {
  return page.evaluate(() => {
    const root = document.scrollingElement ?? document.documentElement;
    const px = root.scrollWidth - root.clientWidth;
    const culprits: string[] = [];
    if (px > 0) {
      const vw = root.clientWidth;
      for (const el of document.querySelectorAll("body *")) {
        const r = el.getBoundingClientRect();
        if (r.right > vw + 1 && r.width > 0) {
          culprits.push(`${el.tagName.toLowerCase()}.${[...el.classList].join(".")} right=${Math.round(r.right)}`);
          if (culprits.length > 8) break;
        }
      }
    }
    return { px, culprits };
  });
}
