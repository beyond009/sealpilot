// @vitest-environment node
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { readManifest, readManifests } from "./manifests";

describe("readManifest", () => {
  it("lists the permissions as the kernel does: its order, its risk, one each", () => {
    const m = readManifest(`
id = "acme.x"
name = { zh = "甲", en = "A" }
description = { zh = "说明", en = "About" }
version = "0.2.0"
api = "1"
kind = "wasm"

[permissions]
read = ["trades{accounts=[2, 1]}", "accounts.labels", "alerts", "alerts"]
write = ["rules", "notes"]
secrets = ["llm", "sign:exchange"]
net = ["b.example.com", "a.example.com"]
routes = ["hook", "api"]
ui = ["settings.section"]
llm = { use = true, purpose = { zh = "目的", en = "Purpose" } }
notify = true

[events]
listen = ["trade.closed@1"]

[client]
remote = ["go"]
`);
    // Permission's derived Ord: variant (Read, Write, SignExchange, SecretsLlm, LlmUse, NotifySend, Net, Route, Ui), then fields.
    expect(m.permissions).toEqual([
      { permission: "read:accounts.labels", risk: "high" },
      { permission: "read:alerts", risk: "medium" },
      { permission: "read:trades{accounts=[2,1]}", risk: "medium" },
      { permission: "write:notes", risk: "medium" },
      { permission: "write:rules", risk: "high" },
      { permission: "secrets:sign:exchange", risk: "high" },
      { permission: "secrets:llm", risk: "high" },
      { permission: "llm:use", risk: "medium" },
      { permission: "notify:send", risk: "low" },
      { permission: "net:a.example.com", risk: "high" },
      { permission: "net:b.example.com", risk: "high" },
      { permission: "route:api", risk: "medium" },
      { permission: "route:hook", risk: "high" },
      { permission: "ui:settings.section", risk: "low" },
    ]);
    expect(m.llm).toEqual({ purpose: { zh: "目的", en: "Purpose" } });
    expect(m.events).toEqual({ listen: ["trade.closed@1"], emit: [], waterfall: [], answer: [] });
    expect(m.default_on).toBe(false);
    expect(m.remote).toEqual(["go"]);
  });

  it("reads every built-in plugin's manifest", () => {
    const all = readManifests(fileURLToPath(new URL("../../../../plugins", import.meta.url)));
    expect(all["ai-mind"].id).toBe("ai.mind");
    expect(all["ai-mind"].permissions.map((p) => p.permission)).toContain("write:health");
    expect(all["ai-mind"].llm?.purpose.en).toMatch(/calm down/);
    expect(all["health-ios-shortcut"].events.emit).toEqual(["health.day@1"]);
    for (const m of Object.values(all)) expect(m.id).toMatch(/^[a-z0-9-]+\.[a-z0-9.-]+$/);
  });
});
