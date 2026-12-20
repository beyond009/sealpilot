// The installable app's build step: bundles src/pwa/sw.ts into /sw.js with the build id and the list of files to
// precache written in, writes /version.json, and links the iOS launch images from index.html.
//
// The build id is a hash of every precached file, so it changes exactly when the shipped app changes: a new id is a
// new worker, which the open app notices and offers as "new version available".

import { build } from "esbuild";
import { createHash } from "node:crypto";
import { readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import type { Plugin, ResolvedConfig } from "vite";
import { isShellPath } from "./src/pwa/cacheRules";
import { splashLinks } from "./src/pwa/splash";

const SW_ENTRY = fileURLToPath(new URL("./src/pwa/sw.ts", import.meta.url));

export async function bundleServiceWorker(buildId: string, precache: string[], minify = true): Promise<string> {
  const r = await build({
    entryPoints: [SW_ENTRY],
    bundle: true,
    write: false,
    format: "iife",
    target: "es2020",
    minify,
    legalComments: "none",
    define: { __BUILD_ID__: JSON.stringify(buildId), __PRECACHE__: JSON.stringify(precache) },
  });
  return `// SealPilot service worker, build ${buildId}\n${r.outputFiles[0].text}`;
}

function walk(dir: string): string[] {
  const out: string[] = [];
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) out.push(...walk(p));
    else out.push(p);
  }
  return out;
}

/** The files to precache (as URL paths) and the build id (a hash of their names and bytes), from a built folder. */
export function shellManifest(outDir: string): { buildId: string; precache: string[] } {
  const files = walk(outDir)
    .map((p) => ({ p, url: "/" + relative(outDir, p).split(sep).join("/") }))
    .filter((f) => isShellPath(f.url) && !f.url.endsWith(".map"))
    .sort((a, b) => (a.url < b.url ? -1 : 1));
  const h = createHash("sha256");
  for (const f of files) h.update(f.url).update("\0").update(readFileSync(f.p)).update("\0");
  return { buildId: h.digest("hex").slice(0, 12), precache: files.map((f) => f.url) };
}

export function pwaPlugin(): Plugin {
  let config: ResolvedConfig;
  return {
    name: "sealpilot-pwa",
    configResolved(c) {
      config = c;
    },
    transformIndexHtml(html) {
      return html.replace("<!-- pwa:splash -->", splashLinks());
    },
    // `npm run dev`: the worker without a precache, so push can be tried locally.
    configureServer(server) {
      server.middlewares.use("/sw.js", (_req, res) => {
        bundleServiceWorker("dev", [], false).then(
          (js) => {
            res.setHeader("content-type", "text/javascript");
            res.setHeader("cache-control", "no-cache");
            res.end(js);
          },
          (e) => {
            res.statusCode = 500;
            res.end(String(e));
          },
        );
      });
    },
    async writeBundle() {
      if (config.command !== "build") return;
      const outDir = resolve(config.root, config.build.outDir);
      const { buildId, precache } = shellManifest(outDir);
      writeFileSync(join(outDir, "sw.js"), await bundleServiceWorker(buildId, precache));
      writeFileSync(join(outDir, "version.json"), JSON.stringify({ build: buildId }) + "\n");
    },
  };
}
