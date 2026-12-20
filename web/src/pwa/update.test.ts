import { describe, expect, it, vi } from "vitest";
import { UPDATE_CHECK_MS, applyUpdate, reloadOnTakeover, updateCheckDue, watchForUpdate, type RegistrationLike, type WorkerLike } from "./update";

class FakeWorker implements WorkerLike {
  state = "installing";
  messages: unknown[] = [];
  private ls: (() => void)[] = [];
  postMessage(m: unknown) {
    this.messages.push(m);
  }
  addEventListener(_: "statechange", l: () => void) {
    this.ls.push(l);
  }
  removeEventListener(_: "statechange", l: () => void) {
    this.ls = this.ls.filter((x) => x !== l);
  }
  to(state: string) {
    this.state = state;
    this.ls.forEach((l) => l());
  }
}

class FakeReg implements RegistrationLike {
  waiting: WorkerLike | null = null;
  installing: WorkerLike | null = null;
  private ls: (() => void)[] = [];
  update = vi.fn(async () => undefined);
  addEventListener(_: "updatefound", l: () => void) {
    this.ls.push(l);
  }
  removeEventListener(_: "updatefound", l: () => void) {
    this.ls = this.ls.filter((x) => x !== l);
  }
  found(w: FakeWorker) {
    this.installing = w;
    this.ls.forEach((l) => l());
  }
}

describe("update detection", () => {
  it("reports a worker already waiting when the page is controlled", () => {
    const reg = new FakeReg();
    const w = new FakeWorker();
    reg.waiting = w;
    const seen = vi.fn();
    watchForUpdate(reg, () => true, seen);
    expect(seen).toHaveBeenCalledWith(w);
  });

  it("reports a new build once it is installed, not while installing", () => {
    const reg = new FakeReg();
    const seen = vi.fn();
    watchForUpdate(reg, () => true, seen);
    const w = new FakeWorker();
    reg.found(w);
    expect(seen).not.toHaveBeenCalled();
    w.to("installed");
    expect(seen).toHaveBeenCalledTimes(1);
    w.to("activating");
    expect(seen).toHaveBeenCalledTimes(1);
  });

  it("the first install (nothing controls the page) is not an update", () => {
    const reg = new FakeReg();
    const seen = vi.fn();
    watchForUpdate(reg, () => false, seen);
    const w = new FakeWorker();
    reg.found(w);
    w.to("installed");
    expect(seen).not.toHaveBeenCalled();
  });

  it("stops watching when asked", () => {
    const reg = new FakeReg();
    const seen = vi.fn();
    const stop = watchForUpdate(reg, () => true, seen);
    const w = new FakeWorker();
    reg.found(w);
    stop();
    w.to("installed");
    expect(seen).not.toHaveBeenCalled();
  });

  it("applying tells the waiting worker to skip waiting", () => {
    const w = new FakeWorker();
    applyUpdate(w);
    expect(w.messages).toEqual([{ type: "SKIP_WAITING" }]);
  });

  it("reloads once on takeover, only after the person asked", () => {
    let fire = () => {};
    const container = { addEventListener: (_: "controllerchange", l: () => void) => (fire = l) };
    let asked = false;
    const reload = vi.fn();
    reloadOnTakeover(container, () => asked, reload);
    fire();
    expect(reload).not.toHaveBeenCalled();
    asked = true;
    fire();
    fire();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it("checks on return to the front at most once a minute, otherwise every half hour", () => {
    expect(updateCheckDue(0, 59_000, true)).toBe(false);
    expect(updateCheckDue(0, 60_000, true)).toBe(true);
    expect(updateCheckDue(0, UPDATE_CHECK_MS - 1, false)).toBe(false);
    expect(updateCheckDue(0, UPDATE_CHECK_MS, false)).toBe(true);
  });
});
