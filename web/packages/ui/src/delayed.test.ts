import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { DelayedFlag, useDelayedLoading } from "./delayed";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe("DelayedFlag", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());
  const make = (opts = {}) => {
    const seen: boolean[] = [];
    const f = new DelayedFlag((v) => seen.push(v), opts, () => Date.now());
    return { f, seen };
  };

  it("never shows for an answer faster than the delay", () => {
    const { f, seen } = make();
    f.set(true);
    vi.advanceTimersByTime(149);
    f.set(false);
    vi.advanceTimersByTime(1000);
    expect(seen).toEqual([]);
    expect(f.shown).toBe(false);
  });

  it("shows after 150 ms and stays at least 300 ms", () => {
    const { f, seen } = make();
    f.set(true);
    vi.advanceTimersByTime(150);
    expect(seen).toEqual([true]);
    vi.advanceTimersByTime(50); // the answer arrives 50 ms after the skeleton appeared
    f.set(false);
    expect(f.shown).toBe(true);
    vi.advanceTimersByTime(249);
    expect(f.shown).toBe(true);
    vi.advanceTimersByTime(1);
    expect(seen).toEqual([true, false]);
  });

  it("hides at once when it has already been shown long enough", () => {
    const { f, seen } = make();
    f.set(true);
    vi.advanceTimersByTime(150 + 500);
    f.set(false);
    expect(seen).toEqual([true, false]);
  });

  it("a new load during the minimum keeps it shown without a blink", () => {
    const { f, seen } = make();
    f.set(true);
    vi.advanceTimersByTime(160);
    f.set(false);
    vi.advanceTimersByTime(100);
    f.set(true);
    vi.advanceTimersByTime(1000);
    expect(seen).toEqual([true]);
    f.set(false);
    expect(seen).toEqual([true, false]);
  });

  it("honours custom timings and delay 0", () => {
    const a = make({ delay: 0, minDuration: 0 });
    a.f.set(true);
    expect(a.seen).toEqual([true]);
    a.f.set(false);
    expect(a.seen).toEqual([true, false]);
    const b = make({ delay: 400, minDuration: 1000 });
    b.f.set(true);
    vi.advanceTimersByTime(399);
    expect(b.seen).toEqual([]);
    vi.advanceTimersByTime(1);
    b.f.set(false);
    vi.advanceTimersByTime(999);
    expect(b.f.shown).toBe(true);
    vi.advanceTimersByTime(1);
    expect(b.f.shown).toBe(false);
  });

  it("dispose drops pending timers and can start again", () => {
    const { f, seen } = make();
    f.set(true);
    f.dispose();
    vi.advanceTimersByTime(1000);
    expect(seen).toEqual([]);
    f.set(true);
    vi.advanceTimersByTime(150);
    expect(seen).toEqual([true]);
  });
});

describe("useDelayedLoading", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("follows the same timing inside React (StrictMode included)", async () => {
    const out: boolean[] = [];
    function Probe({ loading }: { loading: boolean }) {
      out.push(useDelayedLoading(loading));
      return null;
    }
    const el = document.createElement("div");
    const root = createRoot(el);
    const { StrictMode } = await import("react");
    const render = (loading: boolean) => act(() => root.render(createElement(StrictMode, null, createElement(Probe, { loading }))));
    await render(true);
    expect(out.at(-1)).toBe(false);
    await act(() => vi.advanceTimersByTime(150));
    expect(out.at(-1)).toBe(true);
    await render(false);
    expect(out.at(-1)).toBe(true);
    await act(() => vi.advanceTimersByTime(300));
    expect(out.at(-1)).toBe(false);
    await act(() => root.unmount());
  });
});
