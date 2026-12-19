import { useEffect, useRef, useState } from "react";

export interface DelayedOptions {
  /** Wait this long before showing anything: a fast answer never flashes a loading state. Default 150 ms. */
  delay?: number;
  /** Once shown, keep it at least this long, so it does not blink off. Default 300 ms. */
  minDuration?: number;
}

export const DEFAULT_DELAY = 150;
export const DEFAULT_MIN = 300;

/**
 * The timing behind useDelayedLoading, without React: feed it `set(loading)`, read `shown`, and it calls
 * `onChange` when `shown` flips. Pure timers, so it can be tested with fake timers.
 */
export class DelayedFlag {
  shown = false;
  private loading = false;
  private shownAt = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private readonly delay: number;
  private readonly min: number;

  constructor(
    private readonly onChange: (shown: boolean) => void,
    opts: DelayedOptions = {},
    private readonly now: () => number = () => Date.now(),
  ) {
    this.delay = opts.delay ?? DEFAULT_DELAY;
    this.min = opts.minDuration ?? DEFAULT_MIN;
  }

  set(loading: boolean) {
    if (loading === this.loading) return;
    this.loading = loading;
    this.clear();
    if (loading) {
      // Still showing from the last round (waiting out its minimum): carry on showing.
      if (this.shown) return;
      if (this.delay <= 0) return this.flip(true);
      this.timer = setTimeout(() => {
        this.timer = null;
        if (this.loading) this.flip(true);
      }, this.delay);
    } else if (this.shown) {
      const left = this.min - (this.now() - this.shownAt);
      if (left <= 0) return this.flip(false);
      this.timer = setTimeout(() => {
        this.timer = null;
        if (!this.loading) this.flip(false);
      }, left);
    }
  }

  /** Stops the timers. A later `set` starts again (React's StrictMode unmounts and remounts effects). */
  dispose() {
    this.clear();
    this.loading = false;
  }

  private flip(v: boolean) {
    this.shown = v;
    if (v) this.shownAt = this.now();
    this.onChange(v);
  }

  private clear() {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
  }
}

/**
 * Whether to show a loading state for `loading`: only after `delay` (150 ms), and then for at least
 * `minDuration` (300 ms). Use it for skeletons, spinners and inline "refreshing" marks alike.
 */
export function useDelayedLoading(loading: boolean, opts: DelayedOptions = {}): boolean {
  const [shown, setShown] = useState(false);
  const flag = useRef<DelayedFlag | null>(null);
  if (!flag.current) flag.current = new DelayedFlag(setShown, opts);
  useEffect(() => {
    flag.current!.set(loading);
  }, [loading]);
  useEffect(() => () => flag.current?.dispose(), []);
  return shown;
}
