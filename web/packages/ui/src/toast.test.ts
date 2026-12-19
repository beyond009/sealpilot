import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ToastQueue } from "./toast";

describe("ToastQueue", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());
  const q = (opts = {}) => new ToastQueue(opts, () => Date.now());

  it("stacks in order and tells listeners", () => {
    const t = q();
    const seen = vi.fn();
    t.subscribe(seen);
    t.push("one");
    t.push({ text: "two", kind: "ok" });
    expect(t.get().map((x) => [x.text, x.kind])).toEqual([
      ["one", "info"],
      ["two", "ok"],
    ]);
    expect(seen).toHaveBeenCalledTimes(2);
  });

  it("dismisses itself after the time for its kind; errors stay longer", () => {
    const t = q();
    t.push({ text: "saved", kind: "ok" });
    t.push({ text: "failed", kind: "error" });
    vi.advanceTimersByTime(3500);
    expect(t.get().map((x) => x.text)).toEqual(["failed"]);
    vi.advanceTimersByTime(3500);
    expect(t.get()).toEqual([]);
  });

  it("ms 0 keeps a toast until dismissed", () => {
    const t = q();
    const id = t.push({ text: "sticky", ms: 0 });
    vi.advanceTimersByTime(60_000);
    expect(t.get()).toHaveLength(1);
    t.dismiss(id);
    expect(t.get()).toHaveLength(0);
  });

  it("drops the oldest past the cap", () => {
    const t = q({ max: 3 });
    for (const s of ["a", "b", "c", "d"]) t.push(s);
    expect(t.get().map((x) => x.text)).toEqual(["b", "c", "d"]);
    // The dropped one's timer is gone too: no late dismiss of a reused slot.
    vi.advanceTimersByTime(4000);
    expect(t.get()).toEqual([]);
  });

  it("folds a repeated message into one, counted, with its time restarted", () => {
    const t = q();
    t.push({ text: "Saved", kind: "ok" });
    vi.advanceTimersByTime(3000);
    t.push({ text: "Saved", kind: "ok" });
    expect(t.get()).toHaveLength(1);
    expect(t.get()[0].repeat).toBe(2);
    vi.advanceTimersByTime(3000);
    expect(t.get()).toHaveLength(1);
    vi.advanceTimersByTime(500);
    expect(t.get()).toHaveLength(0);
    // Same text from another sender, or of another kind, is a separate toast.
    t.push({ text: "x", from: "A" });
    t.push({ text: "x", from: "B" });
    t.push({ text: "x", kind: "error", from: "A" });
    expect(t.get()).toHaveLength(3);
  });

  it("pause holds the timers and resume gives back the time left", () => {
    const t = q();
    t.push({ text: "hello", ms: 1000 });
    vi.advanceTimersByTime(600);
    t.pause();
    vi.advanceTimersByTime(10_000);
    expect(t.get()).toHaveLength(1);
    t.resume();
    vi.advanceTimersByTime(399);
    expect(t.get()).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(t.get()).toHaveLength(0);
  });

  it("a toast pushed while paused waits for resume", () => {
    const t = q();
    t.pause();
    t.push({ text: "later", ms: 500 });
    vi.advanceTimersByTime(5000);
    expect(t.get()).toHaveLength(1);
    t.resume();
    vi.advanceTimersByTime(500);
    expect(t.get()).toHaveLength(0);
  });

  it("clear empties the stack and its timers", () => {
    const t = q();
    t.push("a");
    t.push("b");
    t.clear();
    expect(t.get()).toEqual([]);
    vi.advanceTimersByTime(10_000);
    expect(t.get()).toEqual([]);
  });
});
