import type { ClientManifest } from "@sealpilot/plugin-client";

/** The browser smoke test's hostile plugin. It may report to its own backend and nothing else. */
export const manifest: ClientManifest = {
  id: "evil.probe",
  name: "Hostile probe (smoke test)",
  sandbox: true,
  permissions: { ui: ["dashboard.card"] },
  events: { listen: ["trade.closed@1"] },
  client: { remote: ["config", "report"] },
};
