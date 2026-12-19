import { describe, expect, it, vi } from "vitest";
import { eventMatches, Grants, rpcPath } from "./permissions";
import { RemoteCache, RemoteClient } from "./remote";
import { PermissionError, type ClientManifest } from "./types";
import { jsonResponse } from "./test-utils";

const manifest: ClientManifest = {
  id: "acme.heatmap",
  permissions: { ui: ["dashboard.card", "not.a.slot"] },
  events: { listen: ["trade.closed@1", "day.closed"] },
  client: { remote: ["byHour", "stats.week", "../evil"] },
};

describe("rpcPath / Grants.remote", () => {
  it("builds the plugin's own path", () => {
    expect(rpcPath("acme.heatmap", "byHour")).toBe("/api/p/acme.heatmap/rpc/byHour");
    expect(new Grants(manifest).remote("stats.week")).toBe("/api/p/acme.heatmap/rpc/stats.week");
  });

  it.each(["../other.plugin/rpc/x", "..", "a/b", "a\\b", "%2e%2e", "x?y=1", "x#y", "", ".hidden", "a..b", "x y", "a".repeat(65)])(
    "refuses method %j",
    (m) => {
      expect(() => rpcPath("acme.heatmap", m)).toThrow(PermissionError);
    },
  );

  it("refuses bad plugin ids", () => {
    for (const id of ["Acme.x", "acme", "acme/../kernel", "acme.x/", ""]) expect(() => rpcPath(id, "m")).toThrow(PermissionError);
  });

  it("refuses methods the manifest does not list (and drops invalid listed ones)", () => {
    const g = new Grants(manifest);
    expect(() => g.remote("secret")).toThrow(/does not list/);
    expect(() => g.remote("../evil")).toThrow(PermissionError);
  });
});

describe("Grants: slots and events", () => {
  const g = new Grants(manifest);
  it("checks slots against the manifest and the v1 list", () => {
    expect(() => g.slot("dashboard.card", "k")).not.toThrow();
    expect(() => g.slot("nav.page", "k")).toThrow(/no ui:nav.page/);
    expect(() => g.slot("not.a.slot", "k")).toThrow(/unknown slot/);
    expect(() => g.slot("dashboard.card", "bad key")).toThrow(/invalid slot key/);
  });

  it("resolves events to the listed version", () => {
    expect(g.event("trade.closed")).toEqual({ name: "trade.closed", version: 1 });
    expect(g.event("trade.closed@1")).toEqual({ name: "trade.closed", version: 1 });
    expect(() => g.event("trade.closed@2")).toThrow(/not @2/);
    expect(() => g.event("fill")).toThrow(/does not listen/);
    expect(g.event("day.closed@3")).toEqual({ name: "day.closed", version: 3 });
  });

  it("matches event types by name and version", () => {
    expect(eventMatches({ name: "trade.closed", version: 1 }, "trade.closed@1")).toBe(true);
    expect(eventMatches({ name: "trade.closed", version: 1 }, "trade.closed@2")).toBe(false);
    expect(eventMatches({ name: "trade.closed", version: null }, "trade.closed@2")).toBe(true);
    expect(eventMatches({ name: "trade.closed", version: 1 }, "trade.opened@1")).toBe(false);
  });
});

describe("RemoteClient", () => {
  it("POSTs JSON to /api/p/<id>/rpc/<method>", async () => {
    const f = vi.fn(async (_url: RequestInfo | URL, _init?: RequestInit) => jsonResponse({ ok: 1 }));
    const c = new RemoteClient({ fetch: f as typeof fetch });
    await expect(c.call(new Grants(manifest), "byHour", { tz: "UTC" })).resolves.toEqual({ ok: 1 });
    expect(f).toHaveBeenCalledTimes(1);
    const [url, init] = f.mock.calls[0];
    expect(url).toBe("/api/p/acme.heatmap/rpc/byHour");
    expect(init?.method).toBe("POST");
    expect(init?.body).toBe('{"tz":"UTC"}');
    expect(init?.credentials).toBe("same-origin");
  });

  it("never fetches for a refused method", async () => {
    const f = vi.fn();
    const c = new RemoteClient({ fetch: f as unknown as typeof fetch });
    await expect(c.call(new Grants(manifest), "../../sealpilot.hello/rpc/x", null)).rejects.toThrow(PermissionError);
    expect(f).not.toHaveBeenCalled();
  });

  it("turns HTTP errors into RemoteError with the server's message", async () => {
    const c = new RemoteClient({ fetch: (async () => jsonResponse({ error: "nope" }, 403)) as typeof fetch });
    await expect(c.call(new Grants(manifest), "byHour", null)).rejects.toMatchObject({ name: "RemoteError", status: 403, message: "nope" });
  });
});

describe("RemoteCache", () => {
  it("shares one call per key and refetches on invalidate (by key or by method)", async () => {
    let n = 0;
    const call = vi.fn(async () => ++n);
    const cache = new RemoteCache(call);
    const k = cache.keyOf("byHour", { b: 1, a: 2 });
    expect(cache.keyOf("byHour", { a: 2, b: 1 })).toBe(k);
    const l = vi.fn();
    cache.subscribe(k, "byHour", { a: 2, b: 1 }, l);
    cache.subscribe(k, "byHour", { a: 2, b: 1 }, l);
    await Promise.resolve();
    expect(call).toHaveBeenCalledTimes(1);
    expect(cache.snapshot(k).data).toBe(1);
    cache.invalidate("byHour");
    await Promise.resolve();
    expect(cache.snapshot(k).data).toBe(2);
    cache.invalidate(k);
    await Promise.resolve();
    expect(cache.snapshot(k).data).toBe(3);
    cache.invalidate("other");
    expect(call).toHaveBeenCalledTimes(3);
  });
});
