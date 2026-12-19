import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { EventStream, MockEventSource } from "./events";

describe("EventStream", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    MockEventSource.instances.length = 0;
  });
  afterEach(() => vi.useRealTimers());

  it("connects on the first subscriber, filters by name and version, closes on the last", async () => {
    const s = new EventStream({ factory: MockEventSource.factory });
    expect(MockEventSource.instances).toHaveLength(0);
    const got: unknown[] = [];
    const off = s.subscribe({ name: "trade.closed", version: 1 }, (e) => got.push(e.payload));
    await vi.advanceTimersByTimeAsync(0);
    const src = MockEventSource.latest()!;
    expect(src.url).toBe("/api/kernel/events");
    expect(s.status).toBe("open");
    src.emit("trade.closed@1", { key: "a" });
    src.emit("trade.closed@2", { key: "b" });
    src.emit("trade.opened@1", { key: "c" });
    src.onmessage?.(new MessageEvent("message", { data: "not json" }));
    expect(got).toEqual([{ key: "a" }]);
    off();
    expect(src.readyState).toBe(2);
    expect(s.status).toBe("idle");
  });

  it("reconnects with backoff after the source gives up", async () => {
    const s = new EventStream({ factory: MockEventSource.factory, minBackoffMs: 1000 });
    s.subscribe({ name: "day.closed", version: null }, () => {});
    await vi.advanceTimersByTimeAsync(0);
    MockEventSource.latest()!.fail(false);
    expect(s.status).toBe("retrying");
    expect(MockEventSource.instances).toHaveLength(1); // the browser retries by itself
    MockEventSource.latest()!.fail(true);
    expect(s.status).toBe("retrying");
    await vi.advanceTimersByTimeAsync(1000);
    expect(MockEventSource.instances).toHaveLength(2);
    expect(s.status).toBe("open");
    MockEventSource.latest()!.fail(true);
    await vi.advanceTimersByTimeAsync(400);
    expect(MockEventSource.instances).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(1000); // 500..1000 ms again: open() reset the backoff
    expect(MockEventSource.instances).toHaveLength(3);
  });

  it("delivers a plugin's subscription only the events addressed to it, without the address list", async () => {
    MockEventSource.instances.length = 0;
    const s = new EventStream({ factory: MockEventSource.factory });
    const a: unknown[] = [];
    const b: unknown[] = [];
    const any: unknown[] = [];
    s.subscribe({ name: "trade.closed", version: 1 }, (e) => a.push(e), "acme.a");
    s.subscribe({ name: "trade.closed", version: 1 }, (e) => b.push(e.payload), "acme.b");
    s.subscribe({ name: "trade.closed", version: 1 }, (e) => any.push(e.payload));
    await Promise.resolve();
    const src = MockEventSource.latest()!;
    src.emit("trade.closed@1", { key: 1 }, { to: ["acme.a"] });
    src.emit("trade.closed@1", { key: 2 }, { to: ["acme.a", "acme.b"] });
    src.emit("trade.closed@1", { key: 3 });
    src.emit("trade.closed@1", { key: 4 }, { to: [] });
    expect(a.map((e) => (e as { payload: { key: number } }).payload.key)).toEqual([1, 2]);
    expect(a.every((e) => !("to" in (e as object)))).toBe(true);
    expect(b).toEqual([{ key: 2 }]);
    expect(any.length).toBe(4);
  });
});
