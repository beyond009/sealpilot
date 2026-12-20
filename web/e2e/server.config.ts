// Target (b): the real server binary on a temporary data directory (see server/global-setup.ts). One worker: the
// tests share one server and one database, and the first project completes the first-run setup for the rest.
import { defineConfig, devices } from "@playwright/test";
import { fileURLToPath } from "node:url";
import { base } from "./shared";

/** The logged-in session the setup project leaves for the others. */
export const STATE = fileURLToPath(new URL("../test-results/server-session.json", import.meta.url));

export default defineConfig({
  ...base,
  testDir: "./server",
  workers: 1,
  fullyParallel: false,
  globalSetup: "./server/global-setup.ts",
  use: { ...base.use, baseURL: process.env.E2E_SERVER_URL },
  projects: [
    { name: "setup", testMatch: /setup\.spec\.ts/, use: { ...devices["Desktop Chrome"], ...base.use, viewport: { width: 1300, height: 900 } } },
    {
      name: "server",
      testIgnore: /(setup|exchange)\.spec\.ts/,
      dependencies: ["setup"],
      use: { ...devices["Desktop Chrome"], ...base.use, viewport: { width: 1300, height: 900 }, storageState: STATE },
    },
    // Adds an exchange account (on the mock exchange), so it runs after every test that needs none.
    {
      name: "exchange",
      testMatch: /exchange\.spec\.ts/,
      dependencies: ["server"],
      use: { ...devices["Desktop Chrome"], ...base.use, viewport: { width: 1300, height: 900 }, storageState: STATE },
    },
  ],
});
