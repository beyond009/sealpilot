// Visual baselines for a few key screens of the demo (its data is fixed, its clock frozen, animations off).
// Baselines: e2e/demo/__screenshots__; refresh with `npm run e2e:update` after an intended change.
import type { Page } from "@playwright/test";
import { expect, open, test } from "../fixtures";

test.use({ frozen: true, fixedTime: true, reducedMotion: "reduce", lang: "en" });

async function steady(page: Page) {
  await page.evaluate(() => document.fonts.ready);
  // Toasts and the route progress bar are transient; a focused caret is not part of the screen.
  await page.addStyleTag({ content: ".sp-toast-region, .sp-route-bar { display: none !important; } *:focus { outline: none !important; }" });
  await page.mouse.move(0, 0);
}

const SCREENS: { name: string; page: string; query?: string; width: number; scheme: "light" | "dark"; full?: boolean; css?: string; maxDiffPixelRatio?: number }[] = [
  { name: "live-desktop-light", page: "live", width: 1300, scheme: "light" },
  { name: "dashboard-desktop-dark", page: "dashboard", width: 1300, scheme: "dark" },
  { name: "trades-phone-light", page: "trades", width: 390, scheme: "light" },
  // The subtitle wrapped one word differently on CI's Chromium (a line near the edge); a narrower box keeps every line clear of it.
  { name: "channels-phone-dark", page: "channels", width: 390, scheme: "dark", css: ".ch-head p.muted { max-width: 300px; }",
    // Dense small text on dark: CI's glyph anti-aliasing alone differs by ~3%; a one-line shift is ~6%.
    maxDiffPixelRatio: 0.045 },
  { name: "accounts-keycheck-desktop-light", page: "accounts", query: "?keycheck=unsafe", width: 1300, scheme: "light" },
  { name: "plugins-desktop-light", page: "plugins", width: 1300, scheme: "light" },
];

for (const s of SCREENS) {
  test(s.name, async ({ page }) => {
    await page.emulateMedia({ colorScheme: s.scheme, reducedMotion: "reduce" });
    await page.setViewportSize({ width: s.width, height: s.width > 600 ? 900 : 844 });
    await open(page, s.page, s.query);
    await steady(page);
    if (s.css) await page.addStyleTag({ content: s.css });
    await expect(page).toHaveScreenshot(`${s.name}.png`, s.maxDiffPixelRatio ? { maxDiffPixelRatio: s.maxDiffPixelRatio } : {});
  });
}
