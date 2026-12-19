import type { ClientManifest } from "@sealpilot/plugin-client";

// Mirrors what plugin.toml would say:
//   id = "sealpilot.hello"
//   [permissions] ui = ["dashboard.card", "settings.section"]
//   [events]      listen = ["trade.closed@1"]
//   [client]      remote = ["summary"]
export const manifest: ClientManifest = {
  id: "sealpilot.hello",
  name: { zh: "示例：今日概览", en: "Example: today" },
  version: "0.1.0",
  permissions: { ui: ["dashboard.card", "settings.section"] },
  events: { listen: ["trade.closed@1"] },
  client: { remote: ["summary"] },
};
