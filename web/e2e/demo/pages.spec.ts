// Every top-level page renders without a console error, in both languages, both themes, desktop and phone width;
// at 390 px nothing scrolls sideways; on a first load the main pages shift by less than 0.1 (CLS).
import { expect, horizontalOverflow, layoutShift, open, PAGES, recordLayoutShift, settle, test, type Lang } from "../fixtures";

test.use({ frozen: true });

const HEADINGS: Record<Lang, Record<string, RegExp>> = {
  en: { rules: /Rules/, channels: /Alert channels/, ai: /AI assistant/, accounts: /Exchange accounts/, plugins: /Plugins/ },
  zh: { rules: /规则/, channels: /提醒渠道|渠道/, ai: /AI/, accounts: /交易所账户|账户/, plugins: /插件/ },
};

for (const lang of ["en", "zh"] as const) {
  for (const colorScheme of ["light", "dark"] as const) {
    for (const width of [1300, 390]) {
      test.describe(`${lang} ${colorScheme} ${width}px`, () => {
        test.use({ lang, colorScheme, viewport: { width, height: width > 600 ? 900 : 844 }, isMobile: width < 600, hasTouch: width < 600 });
        for (const id of PAGES) {
          test(id, async ({ page }) => {
            await open(page, id);
            // The page is the one asked for, in the language asked for.
            await expect(page.locator("html")).toBeAttached();
            const nav = page.locator(".nav-item[aria-current='page']");
            await expect(nav).toHaveCount(1);
            const heading = HEADINGS[lang][id];
            if (heading) await expect(page.locator("main.page h1, main.page h2").first()).toHaveText(heading);
            const text = await page.locator("main.page").innerText();
            if (lang === "zh") expect(text).toMatch(/[\u4e00-\u9fff]/);
            expect(text).not.toMatch(/\b(undefined|NaN)\b|\[object Object\]/);
            if (width < 600) {
              const o = await horizontalOverflow(page);
              expect(o.px, `scrolls sideways by ${o.px}px: ${o.culprits.join(", ")}`).toBeLessThanOrEqual(1);
            }
          });
        }
      });
    }
  }
}

test.describe("layout shift on first load", () => {
  for (const id of ["live", "dashboard", "trades", "rules", "channels", "accounts", "plugins", "ai", "trial"] as const) {
    for (const width of [1300, 390]) {
      test(`${id} ${width}px`, async ({ page }) => {
        await page.setViewportSize({ width, height: 900 });
        await recordLayoutShift(page);
        await open(page, id);
        // Late shifts (fonts, plugin banners) count too.
        await page.waitForTimeout(1200);
        const { cls, shifts } = await layoutShift(page);
        expect(cls, `CLS ${cls.toFixed(3)}: ${JSON.stringify(shifts)}`).toBeLessThan(0.1);
      });
    }
  }
});

test("a reload keeps the page and the language", async ({ page }) => {
  await open(page, "trades");
  await page.getByRole("button", { name: "中文" }).click();
  await expect(page.locator(".nav-item[aria-current='page']")).toHaveText(/交易/);
  await page.reload();
  await settle(page);
  await expect(page.locator(".nav-item[aria-current='page']")).toHaveText(/交易/);
});
