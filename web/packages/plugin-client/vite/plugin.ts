// Node-side build helpers for @sealpilot/plugin-client (not part of the browser bundle).
//
//  - bundlePlugin(entry): builds a plugin's browser entry into the module text a sandbox frame
//    runs. React, ReactDOM, @sealpilot/ui and @sealpilot/plugin-client are not bundled: they
//    resolve to the copies the sandbox runtime provides. A plugin's own stylesheet (`import
//    "./x.css"`) is bundled as code that adds it to the document once, as a <style> element.
//  - buildSandboxRuntime(): the runtime script every frame loads (React + ReactDOM + UI + guest ctx).
//  - sealpilotPlugins(): a Vite plugin exposing both as imports:
//      import sandboxAssets from "@sealpilot/plugin-client/sandbox-assets"   (virtual:sealpilot/sandbox-assets)
//      import bundle from "./my-plugin/index.tsx?sp-sandbox-bundle"
import { build, type Plugin as EsbuildPlugin } from "esbuild";
import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import type { Plugin } from "vite";

const here = dirname(fileURLToPath(import.meta.url));
const pkgRoot = resolve(here, "..");
const uiRoot = resolve(pkgRoot, "../ui");
const webRoot = resolve(pkgRoot, "../..");

/** Imports a plugin bundle gets from the sandbox runtime (window.__sealpilot.modules). */
export const SHARED_MODULES = [
  "react",
  "react/jsx-runtime",
  "react/jsx-dev-runtime",
  "react-dom",
  "react-dom/client",
  "@sealpilot/ui",
  "@sealpilot/plugin-client",
  // In-page (official) plugins only: the page's host, for plugins that render a slot themselves. Sandboxed
  // frames do not provide it, so a sandboxed bundle that imports it fails to load.
  "@sealpilot/plugin-client/host",
] as const;

const escapeRe = (s: string) => s.replace(/[.*+?^${}()|[\]\\/]/g, "\\$&");

function workspaceAlias(): EsbuildPlugin {
  return {
    name: "sealpilot-workspace",
    setup(b) {
      b.onResolve({ filter: /^@sealpilot\/ui$/ }, () => ({ path: resolve(uiRoot, "src/index.ts") }));
      b.onResolve({ filter: /^@sealpilot\/plugin-client$/ }, () => ({ path: resolve(pkgRoot, "src/index.ts") }));
    },
  };
}

function sharedGlobals(): EsbuildPlugin {
  const filter = new RegExp(`^(${SHARED_MODULES.map(escapeRe).join("|")})$`);
  return {
    name: "sealpilot-shared",
    setup(b) {
      b.onResolve({ filter }, (a) => ({ path: a.path, namespace: "sp-shared" }));
      b.onLoad({ filter: /.*/, namespace: "sp-shared" }, (a) => ({
        contents: `var m = globalThis.__sealpilot && globalThis.__sealpilot.modules[${JSON.stringify(a.path)}];
if (!m) throw new Error("the sandbox runtime does not provide ${a.path}");
module.exports = m;`,
        loader: "js",
      }));
    },
  };
}

/**
 * `import "./x.css"` in a plugin: the bundle adds the stylesheet to the document it runs in (the page
 * for official plugins, the frame for sandboxed ones) as a <style> element at the end of <head>, so it
 * comes after the app's own stylesheet in the cascade. A stylesheet shared by several plugins (one
 * file, bundled into each) is added once: the element carries a hash of the text.
 */
function cssAsStyle(): EsbuildPlugin {
  return {
    name: "sealpilot-css",
    setup(b) {
      b.onLoad({ filter: /\.css$/ }, async (a) => {
        const css = readFileSync(a.path, "utf8");
        const { createHash } = await import("node:crypto");
        const id = createHash("sha256").update(css).digest("hex").slice(0, 16);
        return {
          contents: `if (typeof document !== "undefined" && !document.querySelector('style[data-sp-css="${id}"]')) {
  const s = document.createElement("style");
  s.setAttribute("data-sp-css", "${id}");
  s.textContent = ${JSON.stringify(css)};
  document.head.appendChild(s);
}`,
          loader: "js",
        };
      });
    },
  };
}

export interface BuildResult {
  code: string;
  /** Source files that went into the build (for watch mode). */
  files: string[];
}

const inputs = (meta: { inputs: Record<string, unknown> } | undefined) =>
  Object.keys(meta?.inputs ?? {})
    .filter((f) => !f.includes(":"))
    .map((f) => resolve(webRoot, f));

/** Builds a plugin's browser entry for a sandbox frame: one ES module, shared modules left to the runtime. */
export async function bundlePlugin(entry: string, opts: { minify?: boolean } = {}): Promise<BuildResult> {
  const r = await build({
    entryPoints: [entry],
    bundle: true,
    write: false,
    format: "esm",
    platform: "browser",
    target: "es2022",
    jsx: "automatic",
    minify: opts.minify ?? true,
    legalComments: "none",
    metafile: true,
    absWorkingDir: webRoot,
    define: { "process.env.NODE_ENV": '"production"' },
    plugins: [sharedGlobals(), cssAsStyle()],
    logLevel: "silent",
  });
  return { code: r.outputFiles[0].text, files: inputs(r.metafile) };
}

/** Builds the sandbox runtime: one classic script with React, ReactDOM, @sealpilot/ui and the guest ctx. */
export async function buildSandboxRuntime(opts: { minify?: boolean } = {}): Promise<BuildResult> {
  const r = await build({
    entryPoints: [resolve(pkgRoot, "src/sandbox/guest.tsx")],
    bundle: true,
    write: false,
    format: "iife",
    platform: "browser",
    target: "es2022",
    jsx: "automatic",
    minify: opts.minify ?? true,
    legalComments: "none",
    metafile: true,
    absWorkingDir: webRoot,
    define: { "process.env.NODE_ENV": '"production"' },
    plugins: [workspaceAlias()],
    logLevel: "silent",
  });
  return { code: r.outputFiles[0].text, files: inputs(r.metafile) };
}

/** tokens.css + ui.css + motion.css + the Archivo variable face (latin, latin-ext) as data: URLs (frames have font-src data: only). */
export function sandboxCss(): BuildResult {
  const files = [resolve(uiRoot, "src/tokens.css"), resolve(uiRoot, "src/ui.css"), resolve(uiRoot, "src/motion.css")];
  let css = files.map((f) => readFileSync(f, "utf8")).join("\n");
  const fontDir = resolve(webRoot, "node_modules/@fontsource-variable/archivo/files");
  const faces: [string, string][] = [
    ["archivo-latin-ext-wdth-normal.woff2", "U+0100-02BA,U+02BD-02C5,U+02C7-02CC,U+02CE-02D7,U+02DD-02FF,U+0304,U+0308,U+0329,U+1D00-1DBF,U+1E00-1E9F,U+1EF2-1EFF,U+2020,U+20A0-20AB,U+20AD-20C0,U+2113,U+2C60-2C7F,U+A720-A7FF"],
    ["archivo-latin-wdth-normal.woff2", "U+0000-00FF,U+0131,U+0152-0153,U+02BB-02BC,U+02C6,U+02DA,U+02DC,U+0304,U+0308,U+0329,U+2000-206F,U+20AC,U+2122,U+2191,U+2193,U+2212,U+2215,U+FEFF,U+FFFD"],
  ];
  for (const [file, range] of faces) {
    const p = resolve(fontDir, file);
    if (!existsSync(p)) continue;
    const b64 = readFileSync(p).toString("base64");
    css =
      `@font-face{font-family:'Archivo Variable';font-style:normal;font-display:swap;font-weight:100 900;font-stretch:62% 125%;` +
      `src:url(data:font/woff2;base64,${b64}) format('woff2-variations');unicode-range:${range}}\n` +
      css;
    files.push(p);
  }
  return { code: css, files };
}

const ASSETS_ID = "virtual:sealpilot/sandbox-assets";
const BUNDLE_SUFFIX = "?sp-sandbox-bundle";

export function sealpilotPlugins(): Plugin {
  return {
    name: "sealpilot-plugins",
    enforce: "pre",
    async resolveId(id, importer) {
      if (id === ASSETS_ID) return "\0" + ASSETS_ID;
      if (id.endsWith(BUNDLE_SUFFIX)) {
        const r = await this.resolve(id.slice(0, -BUNDLE_SUFFIX.length), importer, { skipSelf: true });
        if (!r) return null;
        return "\0sp-bundle:" + r.id;
      }
      return null;
    },
    async load(id) {
      if (id === "\0" + ASSETS_ID) {
        const [rt, css] = [await buildSandboxRuntime(), sandboxCss()];
        for (const f of [...rt.files, ...css.files]) this.addWatchFile(f);
        return `export default ${JSON.stringify({ runtime: rt.code, css: css.code })};`;
      }
      if (id.startsWith("\0sp-bundle:")) {
        const b = await bundlePlugin(id.slice("\0sp-bundle:".length));
        for (const f of b.files) this.addWatchFile(f);
        return `export default ${JSON.stringify(b.code)};`;
      }
      return null;
    },
  };
}
