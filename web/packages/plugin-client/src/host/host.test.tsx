import { act, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createRuntime } from "../ctx";
import { EffectScope } from "../effects";
import { EnvStore } from "../env";
import { EventStream, MockEventSource } from "../events";
import { definePlugin, useEvent, usePlugin, useRemote, useT } from "../index";
import { guestBackend } from "../sandbox/backend";
import { GuestBridge } from "../sandbox/guestBridge";
import { flush, jsonResponse, render } from "../test-utils";
import type { ClientManifest, PluginCtx } from "../types";
import { PluginHost } from "./PluginHost";
import { PluginHostProvider, Slot } from "./react";

const manifest = (id: string, extra: Partial<ClientManifest> = {}): ClientManifest => ({
  id,
  name: { en: `Plugin ${id}`, zh: `插件 ${id}` },
  permissions: { ui: ["dashboard.card", "settings.section"] },
  events: { listen: ["trade.closed@1"] },
  client: { remote: ["summary"] },
  ...extra,
});

function newHost(fetchImpl?: typeof fetch) {
  MockEventSource.instances.length = 0;
  const f = fetchImpl ?? ((async (url: string) => jsonResponse({ url, n: 1 })) as unknown as typeof fetch);
  return new PluginHost({ lang: "en", theme: "light", fetch: f, sandboxAssets: async () => ({ runtime: "", css: "" }), events: new EventStream({ factory: MockEventSource.factory }), log: () => {}, ui: { openWindow: vi.fn() } });
}

describe("PluginHost (in-page)", () => {
  let host: PluginHost;
  beforeEach(() => {
    host = newHost();
  });
  afterEach(() => host.destroy());

  it("renders contributions in order and removes them on disable, undoing effects LIFO", async () => {
    const undone: string[] = [];
    const a = definePlugin({
      id: "sealpilot.a",
      apply(ctx) {
        ctx.effect(() => "first", (v) => undone.push(v));
        ctx.slots.register({ name: "dashboard.card", key: "late", order: 50 }, () => <p>A-late</p>);
        ctx.slots.register({ name: "dashboard.card", key: "early", order: 1 }, () => <p>A-early</p>);
        ctx.effect(() => "last", (v) => undone.push(v));
      },
    });
    const b = definePlugin({ id: "sealpilot.b", apply: (ctx) => void ctx.slots.register({ name: "dashboard.card", key: "x", order: 10 }, () => <p>B</p>) });
    host.register({ manifest: manifest("sealpilot.a"), definition: a });
    host.register({ manifest: manifest("sealpilot.b"), definition: b });
    await host.enable("sealpilot.a");
    await host.enable("sealpilot.b");
    const v = await render(
      <PluginHostProvider host={host}>
        <Slot name="dashboard.card" />
      </PluginHostProvider>,
    );
    expect([...v.container.querySelectorAll("p")].map((p) => p.textContent)).toEqual(["A-early", "B", "A-late"]);
    await act(async () => host.disable("sealpilot.a"));
    expect([...v.container.querySelectorAll("p")].map((p) => p.textContent)).toEqual(["B"]);
    expect(undone).toEqual(["last", "first"]);
    expect(host.status("sealpilot.a")?.state).toBe("disabled");
    await v.unmount();
  });

  it("labels a contribution with the plugin's slot.<slot>.<key> string, else its name", async () => {
    const a = definePlugin({
      id: "sealpilot.a",
      i18n: { en: { "slot.ai.tab.ask": "Ask" }, zh: { "slot.ai.tab.ask": "问答" } },
      apply(ctx) {
        ctx.slots.register({ name: "ai.tab", key: "ask" }, () => <p>ask</p>);
        ctx.slots.register({ name: "ai.tab", key: "other" }, () => <p>other</p>);
      },
    });
    host.register({ manifest: manifest("sealpilot.a", { permissions: { ui: ["ai.tab"] } }), definition: a });
    await host.enable("sealpilot.a");
    const [ask, other] = host.slots.list("ai.tab");
    expect(host.slotLabel(ask)).toBe("Ask");
    expect(host.slotLabel(other)).toBe("Plugin sealpilot.a");
    host.setEnv({ lang: "zh" });
    expect(host.slotLabel(ask)).toBe("问答");
  });

  it("a filtered slot renders one contribution (a page from nav.page, a tab from ai.tab)", async () => {
    const a = definePlugin({
      id: "sealpilot.a",
      apply(ctx) {
        ctx.slots.register({ name: "dashboard.card", key: "one" }, () => <p>one</p>);
        ctx.slots.register({ name: "dashboard.card", key: "two" }, () => <p>two</p>);
      },
    });
    host.register({ manifest: manifest("sealpilot.a"), definition: a });
    await host.enable("sealpilot.a");
    const v = await render(
      <PluginHostProvider host={host}>
        <Slot name="dashboard.card" filter={(c) => c.key === "two"} fallback={<i>none</i>} />
        <Slot name="dashboard.card" filter={() => false} fallback={<i>none</i>} />
      </PluginHostProvider>,
    );
    expect([...v.container.querySelectorAll("p")].map((p) => p.textContent)).toEqual(["two"]);
    expect(v.container.querySelector("i")?.textContent).toBe("none");
    await v.unmount();
  });

  it("isolates a crashing contribution behind its own boundary", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const bad = definePlugin({
      id: "sealpilot.bad",
      apply: (ctx) =>
        void ctx.slots.register({ name: "dashboard.card", key: "boom", order: 1 }, () => {
          throw new Error("boom");
        }),
    });
    const good = definePlugin({ id: "sealpilot.good", apply: (ctx) => void ctx.slots.register({ name: "dashboard.card", key: "ok", order: 2 }, () => <p>fine</p>) });
    host.register({ manifest: manifest("sealpilot.bad"), definition: bad });
    host.register({ manifest: manifest("sealpilot.good"), definition: good });
    await host.enable("sealpilot.bad");
    await host.enable("sealpilot.good");
    const v = await render(
      <PluginHostProvider host={host}>
        <h1>page</h1>
        <Slot name="dashboard.card" />
      </PluginHostProvider>,
    );
    expect(v.container.querySelector("h1")?.textContent).toBe("page");
    expect(v.container.querySelector("p")?.textContent).toBe("fine");
    const note = v.container.querySelector("[data-plugin-failed]");
    expect(note?.textContent).toContain("Plugin sealpilot.bad");
    expect(host.status("sealpilot.bad")?.state).toBe("active");
    await v.unmount();
    // Two more crashes within ten minutes disable it.
    for (let i = 0; i < 2; i++) {
      const again = await render(
        <PluginHostProvider host={host}>
          <Slot name="dashboard.card" />
        </PluginHostProvider>,
      );
      await again.unmount();
    }
    expect(host.status("sealpilot.bad")).toMatchObject({ state: "failed" });
    expect(host.status("sealpilot.bad")?.error).toMatch(/3 times/);
    expect(host.status("sealpilot.good")?.state).toBe("active");
  });

  it("a plugin whose apply throws is failed and leaves nothing behind", async () => {
    const stop = vi.fn();
    host.register({
      manifest: manifest("sealpilot.c"),
      definition: definePlugin({
        id: "sealpilot.c",
        apply(ctx) {
          ctx.effect(() => 1, stop);
          ctx.slots.register({ name: "dashboard.card", key: "k" }, () => null);
          throw new Error("nope");
        },
      }),
    });
    await host.enable("sealpilot.c");
    expect(host.status("sealpilot.c")).toMatchObject({ state: "failed", error: "nope" });
    expect(stop).toHaveBeenCalledTimes(1);
    expect(host.slots.list("dashboard.card")).toHaveLength(0);
  });

  it("refuses in-page third-party plugins and mismatched ids", () => {
    const def = definePlugin({ id: "acme.x", apply: () => {} });
    expect(() => host.register({ manifest: manifest("acme.x"), definition: def })).toThrow(/must run sandboxed/);
    expect(() => host.register({ manifest: manifest("sealpilot.y", { sandbox: true }), definition: { ...def, id: "sealpilot.y" } })).toThrow(/flagged sandbox/);
    expect(() => host.register({ manifest: manifest("sealpilot.z"), definition: def })).toThrow(/does not match/);
  });

  it("enforces the manifest inside ctx", async () => {
    let ctx!: PluginCtx;
    host.register({ manifest: manifest("sealpilot.p"), definition: definePlugin({ id: "sealpilot.p", apply: (c) => void (ctx = c) }) });
    await host.enable("sealpilot.p");
    expect(() => ctx.slots.register({ name: "nav.page", key: "k" }, () => null)).toThrow(/no ui:nav.page/);
    expect(() => ctx.on("fill", () => {})).toThrow(/does not listen/);
    await expect(ctx.remote.call("other")).rejects.toThrow(/does not list/);
    await expect(ctx.remote.call("summary", { a: 1 })).resolves.toEqual({ url: "/api/p/sealpilot.p/rpc/summary", n: 1 });
    await expect(ctx.ui.open("javascript:alert(1)")).rejects.toThrow(/refuses/);
  });

  it("waits for injected services", async () => {
    host.register({ manifest: manifest("sealpilot.w"), definition: definePlugin({ id: "sealpilot.w", inject: ["trades", "llm"], apply: () => {} }) });
    await host.setServices(["trades"]);
    await host.enable("sealpilot.w");
    expect(host.status("sealpilot.w")).toMatchObject({ state: "waiting", missing: ["llm"] });
    await host.setServices(["trades", "llm"]);
    expect(host.status("sealpilot.w")?.state).toBe("active");
    await host.setServices(["trades"]);
    expect(host.status("sealpilot.w")?.state).toBe("waiting");
  });

  it("useRemote caches, events invalidate, t() follows lang, dialogs and toasts render in the host", async () => {
    let n = 0;
    const f = vi.fn(async () => jsonResponse({ n: ++n }));
    host = newHost(f as unknown as typeof fetch);
    function Card() {
      const ctx = usePlugin();
      const t = useT();
      const { data } = useRemote<{ n: number }>("summary");
      const [ev, setEv] = useState("none");
      useEvent<{ key: string }>("trade.closed", (p) => setEv(p.key));
      return (
        <div>
          <span data-t="">{t("hello", { who: "x" })}</span>
          <span data-n="">{data?.n ?? "-"}</span>
          <span data-ev="">{ev}</span>
          <button onClick={() => void ctx.ui.dialog({ title: "Sure?", body: "<b>no markup</b>" })}>d</button>
        </div>
      );
    }
    host.register({
      manifest: manifest("sealpilot.r"),
      definition: definePlugin({
        id: "sealpilot.r",
        i18n: { en: { hello: "Hello {who}" }, zh: { hello: "你好 {who}" } },
        apply(ctx) {
          ctx.slots.register({ name: "dashboard.card", key: "r" }, Card);
          ctx.slots.register({ name: "settings.section", key: "r2" }, Card);
          ctx.on("trade.closed", () => {
            ctx.invalidate("summary");
            ctx.ui.toast({ text: "closed", kind: "ok" });
          });
        },
      }),
    });
    await host.enable("sealpilot.r");
    const v = await render(
      <PluginHostProvider host={host}>
        <Slot name="dashboard.card" />
        <Slot name="settings.section" />
      </PluginHostProvider>,
    );
    await flush();
    expect(f).toHaveBeenCalledTimes(1); // two components, one cached call
    expect([...v.container.querySelectorAll("[data-n]")].map((e) => e.textContent)).toEqual(["1", "1"]);
    // Addressed to another plugin, or to nobody: not delivered.
    await act(async () => MockEventSource.latest()!.emit("trade.closed@1", { key: "x" }, { to: ["acme.other"] }));
    await act(async () => MockEventSource.latest()!.emit("trade.closed@1", { key: "y" }));
    await flush();
    expect(f).toHaveBeenCalledTimes(1);
    await act(async () => MockEventSource.latest()!.emit("trade.closed@1", { key: "k" }, { to: ["sealpilot.r"] }));
    await flush();
    expect(f).toHaveBeenCalledTimes(2);
    expect(v.container.querySelector("[data-n]")?.textContent).toBe("2");
    expect(document.querySelector(".sp-toast")?.textContent).toContain("closed");
    expect(v.container.querySelector("[data-ev]")?.textContent).toBe("k");
    await act(async () => host.setEnv({ lang: "zh" }));
    expect(v.container.querySelector("[data-t]")?.textContent).toBe("你好 x");
    await act(async () => v.container.querySelector("button")!.click());
    const dlg = document.querySelector(".sp-dialog")!;
    expect(dlg.querySelector("h2")?.textContent).toBe("Sure?");
    expect(dlg.querySelector("b")?.textContent).toBe("插件 sealpilot.r"); // the plugin name, not the body's markup
    expect(dlg.textContent).toContain("<b>no markup</b>");
    await act(async () => (dlg.querySelector("button") as HTMLButtonElement).click());
    expect(document.querySelector(".sp-dialog")).toBeNull();
    await v.unmount();
  });

  it("ui.open shows the host name and opens only after confirmation", async () => {
    const openWindow = vi.fn();
    host = new PluginHost({ lang: "en", theme: "light", events: new EventStream({ factory: MockEventSource.factory }), ui: { openWindow }, log: () => {} });
    let ctx!: PluginCtx;
    host.register({ manifest: manifest("sealpilot.o"), definition: definePlugin({ id: "sealpilot.o", apply: (c) => void (ctx = c) }) });
    await host.enable("sealpilot.o");
    const v = await render(<PluginHostProvider host={host} />);
    let p!: Promise<boolean>;
    await act(async () => void (p = ctx.ui.open("https://docs.example.com/a?b=1")));
    expect(document.querySelector("[data-open-host]")?.textContent).toBe("docs.example.com");
    await act(async () => (document.querySelector(".sp-dialog button") as HTMLButtonElement).click()); // Cancel first
    await expect(p).resolves.toBe(false);
    expect(openWindow).not.toHaveBeenCalled();
    await act(async () => void (p = ctx.ui.open("https://docs.example.com/")));
    const buttons = document.querySelectorAll<HTMLButtonElement>(".sp-dialog button");
    await act(async () => buttons[buttons.length - 1].click());
    await expect(p).resolves.toBe(true);
    expect(openWindow).toHaveBeenCalledWith("https://docs.example.com/");
    await v.unmount();
  });
});

describe("one ctx contract", () => {
  it("the same plugin source registers the same slots and calls the same paths in-page and over the bridge", async () => {
    const calls: string[] = [];
    const fetchImpl = (async (url: string) => {
      calls.push(url);
      return jsonResponse({ ok: true });
    }) as unknown as typeof fetch;
    const source = definePlugin({
      id: "sealpilot.same",
      apply(ctx) {
        ctx.slots.register({ name: "dashboard.card", key: "one", order: 5 }, () => null);
        ctx.slots.register({ name: "settings.section", key: "two" }, () => null);
        void ctx.remote.call("summary", { x: 1 });
      },
    });

    // In-page host.
    const inPage = newHost(fetchImpl);
    inPage.register({ manifest: manifest("sealpilot.same"), definition: source });
    await inPage.enable("sealpilot.same");
    await flush();

    // Sandbox: the guest backend talks to a real BridgeHost through fake windows.
    const sandboxHost = newHost(fetchImpl);
    sandboxHost.register({ manifest: manifest("sealpilot.same", { sandbox: true }), bundle: "/* not loaded in this test */" });
    // Pretend the plugin is running so the bridge accepts its frame.
    (sandboxHost as unknown as { plugins: Map<string, { scope: EffectScope }> }).plugins.get("sealpilot.same")!.scope = new EffectScope();
    const guestSelf = new EventTarget();
    const parent = {
      postMessage: (data: unknown) => void sandboxHost.bridge.handleMessage({ source: frameWin, data }),
    };
    const frameWin = {
      postMessage: (data: unknown) => {
        const ev = new Event("message");
        Object.assign(ev, { data, source: parent });
        guestSelf.dispatchEvent(ev);
      },
    };
    sandboxHost.bridge.addFrame(frameWin, { pluginId: "sealpilot.same", role: "main" });
    // Hello (id 0) is the bootstrap's; do it by hand.
    await sandboxHost.bridge.handleMessage({ source: frameWin, data: { v: 1, id: 0, op: "frame.hello", args: {} } });
    const bridge = new GuestBridge(parent, guestSelf as unknown as Window);
    const g = guestBackend(bridge, "main");
    const rt = createRuntime({ def: source, manifest: manifest("sealpilot.same"), backend: g.backend, env: new EnvStore({ lang: "en", theme: "light" }), scope: new EffectScope() });
    await source.apply(rt.ctx);
    await flush();

    const ids = (h: PluginHost) => [...h.slots.list("dashboard.card"), ...h.slots.list("settings.section")].map((c) => `${c.id}@${c.order}`);
    expect(ids(sandboxHost)).toEqual(ids(inPage));
    expect(ids(inPage)).toEqual(["sealpilot.same/dashboard.card/one@5", "sealpilot.same/settings.section/two@100"]);
    expect(calls).toEqual(["/api/p/sealpilot.same/rpc/summary", "/api/p/sealpilot.same/rpc/summary"]);
    expect(sandboxHost.slots.list("dashboard.card")[0].sandbox).toBe(true);
    inPage.destroy();
    sandboxHost.destroy();
  });
});
