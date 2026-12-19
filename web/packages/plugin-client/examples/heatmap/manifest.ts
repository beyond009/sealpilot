import type { ClientManifest } from "@sealpilot/plugin-client";

// A third-party plugin: its id is outside the official prefixes, so it always runs sandboxed.
//   id = "acme.heatmap"
//   [permissions] ui = ["dashboard.card"]
//   [events]      listen = ["trade.closed@1"]
//   [client]      remote = ["byHour"], sandbox = true
export const manifest: ClientManifest = {
  id: "acme.heatmap",
  name: { zh: "Acme 时段热力图", en: "Acme hour heatmap" },
  version: "1.0.0",
  sandbox: true,
  permissions: { ui: ["dashboard.card"] },
  events: { listen: ["trade.closed@1"] },
  client: { remote: ["byHour"] },
};
