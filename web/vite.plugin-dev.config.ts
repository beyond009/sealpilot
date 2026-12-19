// Static build of the plugin runtime harness (plugin-dev.html), used by the browser smoke test.
// Not part of the app build: the output goes to dist-plugin-dev/, which is git-ignored.
import { defineConfig, mergeConfig } from "vite";
import base from "./vite.config";

export default mergeConfig(
  base,
  defineConfig({
    build: {
      outDir: "dist-plugin-dev",
      emptyOutDir: true,
      rollupOptions: { input: { "plugin-dev": "plugin-dev.html" } },
    },
  }),
);
