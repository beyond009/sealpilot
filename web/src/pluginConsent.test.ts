import { describe, expect, it } from "vitest";
import { byRisk, confirmBody, consentKey, consentRows, consentState, filterMarket, formatSize, marketAction, tickAll, type MarketItem, type Staged } from "./pluginConsent";

const fresh = (): Staged => ({
  token: "t1",
  id: "acme.heatmap",
  version: "1.0.0",
  name: { zh: "热力图", en: "Heatmap" },
  description: null,
  license: "MIT",
  repository: "https://github.com/acme/heatmap",
  sha256: "a".repeat(64),
  size: 20480,
  source: "market",
  signer: { name: "SealPilot marketplace", key_id: "0123456789ABCDEF", official: true },
  trust: "reviewed",
  world: "analyzer",
  permissions: [
    { permission: "ui:dashboard.card", risk: "low" },
    { permission: "read:trades{accounts=[1]}", risk: "medium" },
    { permission: "net:api.example.com", risk: "high" },
  ],
  risk: "high",
  llm: null,
  warnings: [],
  attestation: { status: "verified" },
  upgrade: null,
  consent_required: ["ui:dashboard.card", "read:trades{accounts=[1]}", "net:api.example.com"],
  expires_in_s: 900,
});

const upgrade = (): Staged => ({
  ...fresh(),
  token: "t2",
  version: "1.1.0",
  permissions: [
    { permission: "ui:dashboard.card", risk: "low" },
    { permission: "read:trades", risk: "medium" },
    { permission: "notify:send", risk: "medium" },
  ],
  upgrade: {
    from: "1.0.0",
    widened: true,
    diff: {
      llm_purpose_changed: false,
      lines: [
        { change: "unchanged", permission: "ui:dashboard.card", risk: "low", grants: "" },
        { change: "widened", permission: "read:trades", previous: "read:trades{accounts=[1]}", risk: "medium", grants: "" },
        { change: "added", permission: "notify:send", risk: "medium", grants: "" },
        { change: "removed", permission: "net:api.example.com", risk: "high", grants: "" },
      ],
    },
  },
  consent_required: ["read:trades", "notify:send"],
});

describe("consent dialog", () => {
  it("a new install needs a tick for every permission, highest risk first", () => {
    const s = fresh();
    const rows = consentRows(s);
    expect(rows.map((r) => r.permission)).toEqual(["net:api.example.com", "read:trades{accounts=[1]}", "ui:dashboard.card"]);
    expect(rows.every((r) => r.needsConsent)).toBe(true);
    expect(rows.every((r) => r.change === null)).toBe(true);

    let st = consentState(s, new Set());
    expect(st.canInstall).toBe(false);
    expect(st.missing).toHaveLength(3);
    expect(st.highRisk).toBe(true);

    st = consentState(s, new Set(["ui:dashboard.card", "read:trades{accounts=[1]}"]));
    expect(st.canInstall).toBe(false);
    expect(st.missing).toEqual(["net:api.example.com"]);

    st = consentState(s, tickAll(s, true));
    expect(st.canInstall).toBe(true);
    expect(consentState(s, tickAll(s, false)).canInstall).toBe(false);
  });

  it("an upgrade needs ticks only for widened and added permissions, and shows removed ones", () => {
    const s = upgrade();
    const rows = consentRows(s);
    const by = Object.fromEntries(rows.map((r) => [r.permission, r]));
    expect(by["read:trades"]).toMatchObject({ change: "widened", needsConsent: true, previous: "read:trades{accounts=[1]}" });
    expect(by["notify:send"]).toMatchObject({ change: "added", needsConsent: true });
    expect(by["ui:dashboard.card"]).toMatchObject({ change: "unchanged", needsConsent: false });
    expect(by["net:api.example.com"]).toMatchObject({ change: "removed", needsConsent: false });
    expect(consentState(s, new Set(["notify:send"])).missing).toEqual(["read:trades"]);
    expect(consentState(s, new Set(["notify:send", "read:trades"])).canInstall).toBe(true);
    expect(consentState(s, new Set(["notify:send", "read:trades"])).highRisk).toBe(false);
  });

  it("a narrower upgrade needs no tick", () => {
    const s = { ...upgrade(), consent_required: [] };
    expect(consentState(s, new Set()).canInstall).toBe(true);
    expect(confirmBody(s, new Set(), true)).toEqual({ token: "t2", consent: [], enable: true });
  });

  it("the body sends only required permissions the owner ticked", () => {
    const s = upgrade();
    const body = confirmBody(s, new Set(["notify:send", "read:trades", "something:else"]), false);
    expect(body).toEqual({ token: "t2", consent: ["read:trades", "notify:send"], enable: false });
    // A filtered permission row maps to the spelling the server asked for.
    const s2 = { ...fresh(), consent_required: ["read:trades"] };
    const row = consentRows(s2).find((r) => r.permission.startsWith("read:trades"))!;
    expect(row.needsConsent).toBe(true);
    expect(consentKey(s2, row)).toBe("read:trades");
  });

  it("an expired staging cannot be installed", () => {
    const s = fresh();
    const t0 = 1_000_000;
    expect(consentState(s, tickAll(s, true), t0 + 899_000, t0).canInstall).toBe(true);
    expect(consentState(s, tickAll(s, true), t0 + 901_000, t0).canInstall).toBe(false);
  });

  it("risk ordering and sizes", () => {
    expect(byRisk([{ permission: "b", risk: "low" }, { permission: "a", risk: "high" }, { permission: "c", risk: "medium" }]).map((r) => r.permission)).toEqual(["a", "c", "b"]);
    expect(formatSize(512)).toBe("512 B");
    expect(formatSize(20480)).toBe("20.0 KB");
    expect(formatSize(3 * 1024 * 1024)).toBe("3.0 MB");
  });
});

const item = (id: string, over: Partial<MarketItem> = {}, cat = "analysis"): MarketItem => ({
  entry: {
    id,
    name: { zh: `插件 ${id}`, en: `Plugin ${id}` },
    description: { zh: "说明", en: "About" },
    version: "1.0.0",
    api: "1",
    kind: "wasm",
    category: cat,
    license: "MIT",
    repository: null,
    commit: null,
    file: `${id}-1.0.0.spx`,
    url: "",
    signature_url: "",
    sha256: "",
    size: 1,
    permissions: [],
    risk: "low",
    published_at: "2026-12-01T00:00:00Z",
  },
  tier: "reviewed",
  installed_version: null,
  update_available: false,
  revoked: null,
  ...over,
});

describe("market list", () => {
  it("actions, search and categories", () => {
    const items = [
      item("acme.c", { installed_version: "1.0.0" }),
      item("acme.a"),
      item("acme.b", { installed_version: "0.9.0", update_available: true }, "alerts"),
      item("acme.d", { revoked: { reason: "x", revoked_at: "2026-12-01T00:00:00Z" } }),
    ];
    expect(items.map(marketAction)).toEqual(["installed", "install", "update", "revoked"]);
    expect(filterMarket(items, "", null, "en").map((m) => m.entry.id)).toEqual(["acme.b", "acme.a", "acme.c", "acme.d"]);
    expect(filterMarket(items, "", "alerts", "en").map((m) => m.entry.id)).toEqual(["acme.b"]);
    expect(filterMarket(items, "插件 acme.a", null, "zh").map((m) => m.entry.id)).toEqual(["acme.a"]);
    expect(filterMarket(items, "nothing here", null, "en")).toEqual([]);
  });
});
