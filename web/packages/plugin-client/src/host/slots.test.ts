import { describe, expect, it, vi } from "vitest";
import { SlotRegistry } from "./slots";

const C = () => null;

describe("SlotRegistry", () => {
  it("orders by order, then plugin id, then key, whatever the registration order", () => {
    const r = new SlotRegistry();
    r.add({ pluginId: "b.two", name: "dashboard.card", key: "x", order: 10, component: C });
    r.add({ pluginId: "a.one", name: "dashboard.card", key: "z", order: 50, component: C });
    r.add({ pluginId: "a.one", name: "dashboard.card", key: "y", order: 10, component: C });
    r.add({ pluginId: "a.one", name: "dashboard.card", key: "a", order: 10, component: C });
    r.add({ pluginId: "c.three", name: "dashboard.card", key: "k", order: -5, component: C });
    expect(r.list("dashboard.card").map((c) => c.id)).toEqual([
      "c.three/dashboard.card/k",
      "a.one/dashboard.card/a",
      "a.one/dashboard.card/y",
      "b.two/dashboard.card/x",
      "a.one/dashboard.card/z",
    ]);
  });

  it("rejects a duplicate key from the same plugin but not from another", () => {
    const r = new SlotRegistry();
    r.add({ pluginId: "a.one", name: "ai.tab", key: "k", order: 1, component: C });
    expect(() => r.add({ pluginId: "a.one", name: "ai.tab", key: "k", order: 2, component: C })).toThrow(/already has key/);
    expect(() => r.add({ pluginId: "b.two", name: "ai.tab", key: "k", order: 2, component: C })).not.toThrow();
  });

  it("removal notifies and keeps snapshots stable between changes", () => {
    const r = new SlotRegistry();
    const l = vi.fn();
    r.subscribe("ai.tab", l);
    const undo = r.add({ pluginId: "a.one", name: "ai.tab", key: "k", order: 1, component: C });
    const snap = r.list("ai.tab");
    expect(r.list("ai.tab")).toBe(snap);
    undo();
    undo();
    expect(r.list("ai.tab")).toHaveLength(0);
    expect(l).toHaveBeenCalledTimes(2);
  });
});
