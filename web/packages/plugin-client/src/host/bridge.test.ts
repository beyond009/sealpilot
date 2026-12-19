import { beforeEach, describe, expect, it, vi } from "vitest";
import { Grants } from "../permissions";
import type { ClientManifest, KernelEvent } from "../types";
import type { EventRef } from "../permissions";
import { BridgeHost, type BridgeDeps, type MessageTarget } from "./bridge";
import { SlotRegistry } from "./slots";
import { HostUi } from "./ui";

const manifest: ClientManifest = {
  id: "acme.heatmap",
  permissions: { ui: ["dashboard.card"] },
  events: { listen: ["trade.closed@1"] },
  client: { remote: ["byHour"] },
};

class FakeWindow implements MessageTarget {
  sent: any[] = [];
  postMessage(m: unknown) {
    this.sent.push(m);
  }
  reply(id: number) {
    return [...this.sent].reverse().find((m) => m.id === id && "ok" in m);
  }
}

function setup(opts: { now?: () => number } = {}) {
  const slots = new SlotRegistry();
  const ui = new HostUi({ openWindow: vi.fn() });
  const remote = vi.fn(async (_g: Grants, method: string, args: unknown) => ({ method, args }));
  const listeners: { ref: EventRef; h: (e: KernelEvent) => void; plugin: string }[] = [];
  const deps: BridgeDeps = {
    plugin: (id) => (id === manifest.id ? { grants: new Grants(manifest), name: "Heatmap", bundle: "export default 1" } : undefined),
    assets: async () => ({ runtime: "/*rt*/", css: "/*css*/" }),
    env: () => ({ lang: "en", theme: "dark" }),
    remote,
    subscribe: (ref, h, plugin) => {
      const e = { ref, h, plugin };
      listeners.push(e);
      return () => listeners.splice(listeners.indexOf(e), 1);
    },
    ui,
    registerSlot: (pluginId, spec) => slots.add({ pluginId, ...spec, sandbox: true }),
    invalidate: vi.fn(),
  };
  const bridge = new BridgeHost(deps, { now: opts.now, burst: 10, perSecond: 5, killAfterRejected: 20 });
  return { bridge, deps, slots, ui, remote, listeners };
}

async function hello(bridge: BridgeHost, win: FakeWindow) {
  await bridge.handleMessage({ source: win, data: { v: 1, id: 0, op: "frame.hello", args: {} } });
  return win.reply(0);
}

describe("BridgeHost", () => {
  let t: ReturnType<typeof setup>;
  let main: FakeWindow;
  beforeEach(async () => {
    t = setup();
    main = new FakeWindow();
    t.bridge.addFrame(main, { pluginId: "acme.heatmap", role: "main" });
  });

  const req = async (win: FakeWindow, id: number, op: string, args: Record<string, unknown> = {}) => {
    await t.bridge.handleMessage({ source: win, data: { v: 1, id, op, args } });
    return win.reply(id);
  };

  it("answers hello with the runtime, the bundle and the manifest, once", async () => {
    const r = await hello(t.bridge, main);
    expect(r.ok).toBe(true);
    expect(r.value).toMatchObject({ runtime: "/*rt*/", css: "/*css*/", bundle: "export default 1", role: "main", env: { theme: "dark" } });
    expect(r.value.manifest.id).toBe("acme.heatmap");
    expect((await hello(t.bridge, main)).error.code).toBe("denied");
  });

  it("ignores messages from any other source", async () => {
    const stranger = new FakeWindow();
    await t.bridge.handleMessage({ source: stranger, data: { v: 1, id: 0, op: "frame.hello", args: {} } });
    await t.bridge.handleMessage({ source: null, data: { v: 1, id: 0, op: "frame.hello", args: {} } });
    expect(stranger.sent).toHaveLength(0);
    expect(main.sent).toHaveLength(0);
    expect(t.bridge.stats.dropped).toBe(2);
  });

  it("ignores malformed messages without replying", async () => {
    await hello(t.bridge, main);
    const n = main.sent.length;
    for (const data of [
      null,
      "remote.call",
      42,
      [],
      { v: 2, id: 1, op: "remote.call", args: {} },
      { v: 1, id: "1", op: "remote.call" },
      { v: 1, id: -1, op: "remote.call" },
      { v: 1, id: 1.5, op: "remote.call" },
      { v: 1, id: 1, op: 5 },
      { v: 1, id: 1, op: "Remote.Call" },
      { v: 1, id: 1, op: "remote.call", args: "x" },
      { v: 1, id: 1, op: "remote.call", args: [1] },
      { v: 1, id: 1, op: "remote.call", args: { big: "x".repeat(2 << 20) } },
    ])
      await t.bridge.handleMessage({ source: main, data });
    expect(main.sent.length).toBe(n);
    expect(t.remote).not.toHaveBeenCalled();
  });

  it("rejects ops before hello and unknown ops", async () => {
    expect((await req(main, 1, "remote.call", { method: "byHour" })).error.code).toBe("not_ready");
    await hello(t.bridge, main);
    expect((await req(main, 2, "kernel.exec", { cmd: "x" })).error.code).toBe("unknown_op");
    expect((await req(main, 3, "vault.sign", {})).error.code).toBe("unknown_op");
  });

  it("checks slots against the manifest; only the main frame registers", async () => {
    await hello(t.bridge, main);
    expect((await req(main, 1, "slots.register", { name: "dashboard.card", key: "heat", order: 40 })).ok).toBe(true);
    expect(t.slots.list("dashboard.card").map((c) => c.id)).toEqual(["acme.heatmap/dashboard.card/heat"]);
    expect((await req(main, 2, "slots.register", { name: "nav.page", key: "x" })).error.code).toBe("denied");
    expect((await req(main, 3, "slots.register", { name: "dashboard.card", key: "../x" })).error.code).toBe("denied");
    expect((await req(main, 4, "slots.register", { name: "dashboard.card", key: "heat" })).error.code).toBe("bad_args");

    const render = new FakeWindow();
    t.bridge.addFrame(render, { pluginId: "acme.heatmap", role: "render", target: { name: "dashboard.card", key: "heat" } });
    await hello(t.bridge, render);
    expect((await req(render, 1, "slots.register", { name: "dashboard.card", key: "other" })).error.code).toBe("denied");
  });

  it("restricts remote calls to the plugin's own listed methods", async () => {
    await hello(t.bridge, main);
    const ok = await req(main, 1, "remote.call", { method: "byHour", args: { tz: "UTC" } });
    expect(ok).toMatchObject({ ok: true, value: { method: "byHour", args: { tz: "UTC" } } });
    for (const [id, method] of [
      [2, "secret"],
      [3, "../../sealpilot.hello/rpc/summary"],
      [4, "byHour/../../x"],
      [5, "%2e%2e"],
      [6, undefined],
    ] as const) {
      expect((await req(main, id, "remote.call", { method })).error.code).toBe("denied");
    }
    expect(t.remote).toHaveBeenCalledTimes(1);
  });

  it("subscribes only to listed events and pushes them to that frame", async () => {
    await hello(t.bridge, main);
    expect((await req(main, 1, "events.subscribe", { event: "fill@1" })).error.code).toBe("denied");
    expect((await req(main, 2, "events.subscribe", { event: "trade.closed@2" })).error.code).toBe("denied");
    const r = await req(main, 3, "events.subscribe", { event: "trade.closed" });
    expect(r.ok).toBe(true);
    expect(t.listeners).toHaveLength(1);
    expect(t.listeners[0].ref).toEqual({ name: "trade.closed", version: 1 });
    // Subscribed on the frame's plugin's behalf, so the stream delivers only events addressed to it.
    expect(t.listeners[0].plugin).toBe("acme.heatmap");
    t.listeners[0].h({ type: "trade.closed@1", name: "trade.closed", version: 1, payload: { key: "k" } });
    expect(main.sent.at(-1)).toMatchObject({ push: "event", sub: r.value, event: { payload: { key: "k" } } });
    await req(main, 4, "events.unsubscribe", { sub: r.value });
    expect(t.listeners).toHaveLength(0);
  });

  it("removing a frame undoes its subscriptions and slot registrations", async () => {
    await hello(t.bridge, main);
    await req(main, 1, "slots.register", { name: "dashboard.card", key: "heat" });
    await req(main, 2, "events.subscribe", { event: "trade.closed" });
    const rec = t.bridge.framesOf("acme.heatmap")[0];
    t.bridge.removeFrame(rec);
    expect(t.slots.list("dashboard.card")).toHaveLength(0);
    expect(t.listeners).toHaveLength(0);
    const n = main.sent.length;
    await req(main, 3, "remote.call", { method: "byHour" });
    expect(main.sent.length).toBe(n);
  });

  it("validates ui ops and routes them to the host ui", async () => {
    await hello(t.bridge, main);
    expect((await req(main, 1, "ui.open", { url: "javascript:alert(1)" })).error.code).toBe("bad_args");
    expect((await req(main, 2, "ui.open", { url: "https://user:pw@example.com" })).error.code).toBe("bad_args");
    expect((await req(main, 3, "ui.toast", { text: "" })).error.code).toBe("bad_args");
    expect((await req(main, 4, "ui.toast", { text: "x".repeat(1000), kind: "evil" })).ok).toBe(true);
    expect(t.ui.get().toasts[0]).toMatchObject({ pluginName: "Heatmap", kind: "info" });
    expect(t.ui.get().toasts[0].text).toHaveLength(300);
    const p = t.bridge.handleMessage({ source: main, data: { v: 1, id: 5, op: "ui.dialog", args: { title: "T", body: "<b>x</b>", actions: [{ id: "a", label: "A" }] } } });
    await vi.waitFor(() => expect(t.ui.get().dialogs).toHaveLength(1));
    expect(t.ui.get().dialogs[0]).toMatchObject({ title: "T", body: "<b>x</b>", pluginId: "acme.heatmap" });
    t.ui.resolve(t.ui.get().dialogs[0].id, "a");
    await p;
    expect(main.reply(5)).toMatchObject({ ok: true, value: "a" });
  });

  it("rate-limits per frame and kills a frame that keeps flooding", async () => {
    let now = 0;
    t = setup({ now: () => now });
    const w = new FakeWindow();
    const onError = vi.fn();
    t.bridge.addFrame(w, { pluginId: "acme.heatmap", role: "main", hooks: { onError } });
    await hello(t.bridge, w);
    for (let i = 1; i <= 15; i++) await req(w, i, "frame.resize", { height: 1 });
    const limited = w.sent.filter((m) => m.error?.code === "rate_limited").length;
    expect(limited).toBe(6); // burst 10, one spent on hello
    now += 1000; // 5 tokens back
    expect((await req(w, 100, "frame.resize", { height: 1 })).ok).toBe(true);
    for (let i = 0; i < 40; i++) await req(w, 200 + i, "frame.resize", { height: 1 });
    expect(onError).toHaveBeenCalledWith("flooded the bridge", "bridge");
    expect(t.bridge.framesOf("acme.heatmap")).toHaveLength(0);
  });

  it("relays invalidate to the plugin's other frames only", async () => {
    await hello(t.bridge, main);
    await req(main, 1, "invalidate", { key: "byHour" });
    expect(t.deps.invalidate).toHaveBeenCalledWith("acme.heatmap", "byHour", t.bridge.framesOf("acme.heatmap")[0]);
    expect((await req(main, 2, "invalidate", { key: 5 })).error.code).toBe("bad_args");
  });

  it("denies everything once the plugin is gone", async () => {
    const w = new FakeWindow();
    t.bridge.addFrame(w, { pluginId: "gone.plugin", role: "main" });
    expect((await hello(t.bridge, w)).error.code).toBe("denied");
  });
});
