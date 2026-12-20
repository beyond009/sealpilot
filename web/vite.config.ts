import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { fileURLToPath } from "node:url";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { Plugin } from "vite";
import { pluginManifests } from "./packages/plugin-client/vite/manifests";
import { bundlePlugin, sealpilotPlugins } from "./packages/plugin-client/vite/plugin";
import { pwaPlugin } from "./pwa-plugin";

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

/**
 * Browser parts of the built-in plugins (`../plugins/<dir>/plugin.toml` with `[client] entry`), bundled with
 * bundlePlugin into `dist/plugins/<id>/client.js`. The server embeds that folder and serves it, per plugin, only
 * while the plugin is on.
 */
function builtinPluginBundles(): Plugin {
  const root = r("../plugins");
  return {
    name: "sealpilot-builtin-plugin-bundles",
    apply: "build",
    async generateBundle() {
      if (!existsSync(root)) return;
      for (const dir of readdirSync(root)) {
        const toml = resolve(root, dir, "plugin.toml");
        if (!existsSync(toml)) continue;
        const src = readFileSync(toml, "utf8");
        const id = /^id\s*=\s*"([^"]+)"/m.exec(src)?.[1];
        // The `entry` key of the [client] table.
        let table = "";
        let entry: string | undefined;
        for (const line of src.split("\n")) {
          const h = /^\s*\[([^\]]+)\]/.exec(line);
          if (h) table = h[1].trim();
          else if (table === "client") entry ??= /^\s*entry\s*=\s*"([^"]+)"/.exec(line)?.[1];
        }
        if (!id || !entry) continue;
        const { code } = await bundlePlugin(resolve(root, dir, entry));
        this.emitFile({ type: "asset", fileName: `plugins/${id}/client.js`, source: code });
      }
    },
  };
}

// pluginManifests: virtual:sealpilot/plugin-manifests, the built-in plugins' manifests (the demo's Plugins page).
// `npm run dev` proxies the API to a locally running server (SEALPILOT_DEV_API, default port 8080).
// /plugin-dev.html (the plugin runtime harness) is served in dev only; the app build has one entry.
// pwaPlugin: the service worker (/sw.js, built with the list of files to precache), /version.json, iOS launch images.
export default defineConfig({
  plugins: [react(), sealpilotPlugins(), builtinPluginBundles(), pluginManifests(r("../plugins")), pwaPlugin()],
  resolve: { alias },
  server: { proxy: { "/api": process.env.SEALPILOT_DEV_API ?? "http://127.0.0.1:8080" } },
});
