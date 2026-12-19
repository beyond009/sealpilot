// The sandbox runtime and stylesheet, built by the @sealpilot/plugin-client/vite plugin.
// Pass the default export to PluginHost: new PluginHost({ sandboxAssets }).
import type { SandboxAssets } from "./host/PluginHost";

export default function sandboxAssets(): Promise<SandboxAssets> {
  return import("virtual:sealpilot/sandbox-assets").then((m) => m.default);
}
