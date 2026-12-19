import { Grants } from "./permissions";

export class RemoteError extends Error {
  constructor(
    message: string,
    readonly status: number,
    readonly code: string = "remote",
  ) {
    super(message);
    this.name = "RemoteError";
  }
}

export interface RemoteClientOptions {
  fetch?: typeof fetch;
  timeoutMs?: number;
}

/**
 * Calls a plugin's own backend: POST /api/p/<id>/rpc/<method>. The path is built and checked by
 * Grants.remote, so a call can never reach another plugin's prefix or a kernel route.
 */
export class RemoteClient {
  private readonly fetchImpl: typeof fetch;
  private readonly timeoutMs: number;

  constructor(opts: RemoteClientOptions = {}) {
    this.fetchImpl = opts.fetch ?? ((...a) => fetch(...a));
    this.timeoutMs = opts.timeoutMs ?? 30_000;
  }

  async call(grants: Grants, method: string, args: unknown): Promise<unknown> {
    const path = grants.remote(method);
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), this.timeoutMs);
    try {
      const res = await this.fetchImpl(path, {
        method: "POST",
        headers: { "content-type": "application/json", accept: "application/json" },
        body: JSON.stringify(args === undefined ? null : args),
        credentials: "same-origin",
        redirect: "error",
        signal: ctl.signal,
      });
      const text = await res.text();
      let body: unknown = null;
      if (text) {
        try {
          body = JSON.parse(text);
        } catch {
          if (res.ok) throw new RemoteError("reply is not JSON", res.status, "bad_reply");
        }
      }
      if (!res.ok) {
        const msg = body && typeof body === "object" && "error" in body ? String((body as { error: unknown }).error) : `HTTP ${res.status}`;
        throw new RemoteError(msg, res.status);
      }
      return body;
    } catch (err) {
      if (err instanceof RemoteError) throw err;
      if (ctl.signal.aborted) throw new RemoteError("timed out", 0, "timeout");
      throw new RemoteError(err instanceof Error ? err.message : String(err), 0, "network");
    } finally {
      clearTimeout(timer);
    }
  }
}

/** JSON with sorted object keys, so {a,b} and {b,a} share a cache entry. */
export function stableKey(v: unknown): string {
  if (v === undefined) return "";
  return JSON.stringify(v, (_k, val) =>
    val && typeof val === "object" && !Array.isArray(val)
      ? Object.fromEntries(Object.keys(val).sort().map((k) => [k, (val as Record<string, unknown>)[k]]))
      : val,
  );
}

export interface RemoteState<T = unknown> {
  data: T | undefined;
  error: Error | undefined;
  loading: boolean;
}

interface Entry {
  key: string;
  method: string;
  args: unknown;
  state: RemoteState;
  listeners: Set<() => void>;
  stale: boolean;
  gen: number;
}

const MAX_IDLE_ENTRIES = 200;

/** The per-plugin cache behind useRemote. invalidate() matches a cache key or a method name. */
export class RemoteCache {
  private entries = new Map<string, Entry>();

  constructor(private readonly call: (method: string, args: unknown) => Promise<unknown>) {}

  keyOf(method: string, args: unknown, key?: string): string {
    return key ?? `${method}:${stableKey(args)}`;
  }

  ensure(key: string, method: string, args: unknown): Entry {
    let e = this.entries.get(key);
    if (!e) {
      e = { key, method, args, state: { data: undefined, error: undefined, loading: false }, listeners: new Set(), stale: true, gen: 0 };
      this.entries.set(key, e);
      this.trim();
    }
    return e;
  }

  snapshot(key: string): RemoteState {
    return this.entries.get(key)?.state ?? IDLE;
  }

  subscribe(key: string, method: string, args: unknown, listener: () => void): () => void {
    const e = this.ensure(key, method, args);
    e.listeners.add(listener);
    if (e.stale && !e.state.loading) this.load(e);
    return () => {
      e.listeners.delete(listener);
    };
  }

  refresh(key: string) {
    const e = this.entries.get(key);
    if (e) this.load(e);
  }

  invalidate(keyOrMethod: string) {
    for (const e of [...this.entries.values()]) {
      if (e.key !== keyOrMethod && e.method !== keyOrMethod) continue;
      e.stale = true;
      if (e.listeners.size > 0) this.load(e);
      else this.entries.delete(e.key);
    }
  }

  private load(e: Entry) {
    const gen = ++e.gen;
    e.stale = false;
    this.set(e, { ...e.state, loading: true });
    this.call(e.method, e.args).then(
      (data) => gen === e.gen && this.set(e, { data, error: undefined, loading: false }),
      (err) => gen === e.gen && this.set(e, { data: e.state.data, error: err instanceof Error ? err : new Error(String(err)), loading: false }),
    );
  }

  private set(e: Entry, state: RemoteState) {
    e.state = state;
    for (const l of [...e.listeners]) l();
  }

  private trim() {
    if (this.entries.size <= MAX_IDLE_ENTRIES) return;
    for (const e of this.entries.values()) {
      if (this.entries.size <= MAX_IDLE_ENTRIES) break;
      if (e.listeners.size === 0) this.entries.delete(e.key);
    }
  }
}

const IDLE: RemoteState = { data: undefined, error: undefined, loading: false };
