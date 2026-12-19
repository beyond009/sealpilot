import { useSyncExternalStore } from "react";

/**
 * Requests in flight, counted: the page's fetch helper calls `track(promise)` and the top-of-page bar
 * (<RouteProgress>) reads the count. Nothing else is kept.
 */
class Activity {
  private n = 0;
  private listeners = new Set<() => void>();
  get = () => this.n;
  subscribe = (l: () => void) => {
    this.listeners.add(l);
    return () => {
      this.listeners.delete(l);
    };
  };
  track<T>(p: Promise<T>): Promise<T> {
    this.bump(1);
    const done = () => this.bump(-1);
    p.then(done, done);
    return p;
  }
  private bump(d: number) {
    this.n = Math.max(0, this.n + d);
    for (const l of this.listeners) l();
  }
}

export const activity = new Activity();

/** How many tracked requests are in flight now. */
export function useActivity(): number {
  return useSyncExternalStore(activity.subscribe, activity.get, activity.get);
}
