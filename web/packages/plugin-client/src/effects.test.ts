import { describe, expect, it, vi } from "vitest";
import { EffectScope } from "./effects";

describe("EffectScope", () => {
  it("disposes LIFO", () => {
    const s = new EffectScope();
    const order: number[] = [];
    for (const i of [1, 2, 3]) s.add(() => order.push(i));
    s.dispose();
    expect(order).toEqual([3, 2, 1]);
    expect(s.size).toBe(0);
  });

  it("keeps going when an undo throws, and reports it", () => {
    const onError = vi.fn();
    const s = new EffectScope(onError);
    const order: string[] = [];
    s.add(() => order.push("a"));
    s.add(() => {
      throw new Error("boom");
    });
    s.add(() => order.push("c"));
    s.dispose();
    expect(order).toEqual(["c", "a"]);
    expect(onError).toHaveBeenCalledTimes(1);
  });

  it("an early undo runs once and leaves the stack", () => {
    const s = new EffectScope();
    const stop = vi.fn();
    const undo = s.add(stop);
    undo();
    undo();
    s.dispose();
    expect(stop).toHaveBeenCalledTimes(1);
  });

  it("undoes at once what is added after dispose", () => {
    const s = new EffectScope();
    s.dispose();
    const stop = vi.fn();
    s.add(stop);
    expect(stop).toHaveBeenCalledTimes(1);
  });

  it("effect(start, stop) passes start's value to stop", () => {
    const s = new EffectScope();
    const stop = vi.fn();
    s.effect(() => 42, stop);
    s.dispose();
    expect(stop).toHaveBeenCalledWith(42);
  });

  it("an async start that settles after dispose is stopped", async () => {
    const s = new EffectScope();
    const stop = vi.fn();
    let resolve!: (v: string) => void;
    s.effect(() => new Promise<string>((r) => (resolve = r)), stop);
    s.dispose();
    resolve("late");
    await Promise.resolve();
    await Promise.resolve();
    expect(stop).toHaveBeenCalledWith("late");
  });

  it("child scopes dispose in LIFO order with their siblings", () => {
    const s = new EffectScope();
    const order: string[] = [];
    s.add(() => order.push("first"));
    const c = s.child();
    c.add(() => order.push("child-1"));
    c.add(() => order.push("child-2"));
    s.add(() => order.push("last"));
    s.dispose();
    expect(order).toEqual(["last", "child-2", "child-1", "first"]);
  });
});
