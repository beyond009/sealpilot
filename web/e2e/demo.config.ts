// Target (a): the demo build (`npm run build:demo`), served statically. No server, no Rust; the mock API in
// web/src/demo answers in the browser. The visual baselines live here only: the demo's data is fixed.
import { defineConfig, devices } from "@playwright/test";
import { base, CI } from "./shared";

const PORT = Number(process.env.E2E_DEMO_PORT ?? 4317);

export default defineConfig({
  ...base,
  testDir: "./demo",
  fullyParallel: true,
  snapshotPathTemplate: "{testDir}/__screenshots__/{testFilePath}/{arg}{ext}",
  expect: {
    ...base.expect,
    toHaveScreenshot: { maxDiffPixelRatio: 0.02, threshold: 0.25, animations: "disabled", caret: "hide", scale: "css" },
  },
  use: { ...base.use, baseURL: `http://127.0.0.1:${PORT}` },
  projects: [{ name: "demo", use: { ...devices["Desktop Chrome"], ...base.use, viewport: { width: 1300, height: 900 } } }],
  webServer: {
    command: `npx vite preview --outDir dist-demo --host 127.0.0.1 --port ${PORT} --strictPort`,
    cwd: "..",
    url: `http://127.0.0.1:${PORT}/`,
    reuseExistingServer: !CI,
    timeout: 30_000,
  },
});
