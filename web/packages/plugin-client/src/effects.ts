import type { Dispose } from "./types";

interface Entry {
  stop: () => void;
  done: boolean;
}

/**
 * A stack of undo functions. dispose() runs them last-in, first-out; a failing undo is reported
 * and the rest still run. Anything added after dispose is undone at once.
 */
export class EffectScope {
  private stack: Entry[] = [];
  private _disposed = false;

  constructor(private readonly onError: (err: unknown) => void = (err) => console.error("[plugin] undo failed", err)) {}

  get disposed(): boolean {
    return this._disposed;
  }

  get size(): number {
    return this.stack.length;
  }

  /** Records an undo. The returned function runs it early (once) and removes it from the stack. */
  add(stop: () => void): Dispose {
    const entry: Entry = { stop, done: false };
    if (this._disposed) {
      this.run(entry);
      return () => {};
    }
    this.stack.push(entry);
    return () => {
      if (entry.done) return;
      const i = this.stack.indexOf(entry);
      if (i >= 0) this.stack.splice(i, 1);
      this.run(entry);
    };
  }

  /** ctx.effect semantics: start now, record stop(value). An async start that settles after dispose is stopped at once. */
  effect<T>(start: () => T | Promise<T>, stop: (value: T) => void): Dispose {
    const value = start();
    if (value instanceof Promise) {
      let undo: Dispose | null = null;
      let cancelled = false;
      value.then(
        (v) => {
          if (cancelled) this.safe(() => stop(v));
          else undo = this.add(() => stop(v));
        },
        (err) => this.onError(err),
      );
      const placeholder = this.add(() => {
        cancelled = true;
        undo?.();
      });
      return placeholder;
    }
    return this.add(() => stop(value));
  }

  /** A child scope whose dispose is recorded here, so it runs in LIFO order with its siblings. */
  child(): EffectScope {
    const c = new EffectScope(this.onError);
    c.detach = this.add(() => c.dispose());
    return c;
  }

  private detach: Dispose | null = null;

  dispose(): void {
    if (this._disposed) return;
    this._disposed = true;
    while (this.stack.length) {
      const entry = this.stack.pop()!;
      this.run(entry);
    }
    const d = this.detach;
    this.detach = null;
    d?.();
  }

  private run(entry: Entry) {
    if (entry.done) return;
    entry.done = true;
    this.safe(entry.stop);
  }

  private safe(f: () => void) {
    try {
      f();
    } catch (err) {
      this.onError(err);
    }
  }
}
