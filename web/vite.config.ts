import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { fileURLToPath } from "node:url";
import { sealpilotPlugins } from "./packages/plugin-client/vite/plugin";

const r = (p: string) => fileURLToPath(new URL(p, import.meta.url));

// Local packages under packages/ are wired by path (here and in tsconfig.json), not npm workspaces,
// so the Docker build's `npm ci` on package.json + package-lock.json alone keeps working.
export const alias = [
  { find: /^@sealpilot\/plugin-client$/, replacement: r("./packages/plugin-client/src/index.ts") },
  { find: /^@sealpilot\/plugin-client\/host$/, replacement: r("./packages/plugin-client/src/host/index.ts") },
  { find: /^@sealpilot\/plugin-client\/sandbox-assets$/, replacement: r("./packages/plugin-client/src/sandbox-assets.ts") },
  { find: /^@sealpilot\/ui$/, replacement: r("./packages/ui/src/index.ts") },
  { find: /^@sealpilot\/ui\/(.*)$/, replacement: r("./packages/ui/src/$1") },
];

// `npm run dev` proxies the API to a locally running server (SEALPILOT_DEV_API, default port 8080).
// /plugin-dev.html (the plugin runtime harness) is served in dev only; the app build has one entry.
export default defineConfig({
  plugins: [react(), sealpilotPlugins()],
  resolve: { alias },
  server: { proxy: { "/api": process.env.SEALPILOT_DEV_API ?? "http://127.0.0.1:8080" } },
});
