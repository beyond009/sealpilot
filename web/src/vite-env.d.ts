/// <reference types="vite/client" />

declare module "virtual:sealpilot/plugin-manifests" {
  import type { PluginManifestInfo } from "../packages/plugin-client/vite/manifests";
  /** Every built-in plugin's plugin.toml, by folder name under plugins/ (see packages/plugin-client/vite/manifests.ts). */
  const manifests: Record<string, PluginManifestInfo>;
  export default manifests;
}
