// Settings both Playwright configs share: the browser, the reporters, what is kept when a test fails.
import { existsSync } from "node:fs";
import { chromium, type PlaywrightTestConfig } from "@playwright/test";

export const CI = !!process.env.CI;

/**
 * The Chromium to run. E2E_CHROMIUM names an executable (a system Chromium, e.g. /usr/bin/chromium); without it
 * Playwright's own Chromium is used (CI installs it with `npx playwright install chromium`). Outside CI a system
 * Chromium at /usr/bin/chromium is picked up when Playwright's is not installed, so `npm run e2e` works on a
 * machine that never downloaded one.
 */
export function chromiumPath(): string | undefined {
  const env = process.env.E2E_CHROMIUM?.trim();
  if (env) return env;
  if (!CI && existsSync("/usr/bin/chromium") && !process.env.PLAYWRIGHT_BROWSERS_PATH) {
    let bundled = false;
    try {
      bundled = existsSync(chromium.executablePath());
    } catch {
      /* not installed */
    }
    return bundled ? undefined : "/usr/bin/chromium";
  }
  return undefined;
}

export const base: PlaywrightTestConfig = {
  forbidOnly: CI,
  retries: CI ? 1 : 0,
  workers: CI ? 4 : undefined,
  timeout: 45_000,
  expect: { timeout: 10_000 },
  reporter: CI ? [["list"], ["html", { open: "never", outputFolder: "../e2e-report" }], ["github"]] : [["list"]],
  outputDir: "../test-results",
  use: {
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
    video: "off",
    launchOptions: { executablePath: chromiumPath() },
    // The app's dates are cut in the browser's time zone; pin it (and the language) so runs agree.
    timezoneId: "UTC",
    locale: "en-US",
    serviceWorkers: "block",
  },
};
