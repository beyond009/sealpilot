import { eventMatches, parseEvent, type EventRef } from "./permissions";
import type { Dispose, KernelEvent } from "./types";

/** The parts of EventSource the stream uses, so tests and the demo can plug in a fake. */
export interface EventSourceLike {
  readonly readyState: number;
  onopen: ((ev: Event) => unknown) | null;
  onmessage: ((ev: MessageEvent) => unknown) | null;
  onerror: ((ev: Event) => unknown) | null;
  close(): void;
}

export type EventSourceFactory = (url: string) => EventSourceLike;
export type StreamStatus = "idle" | "connecting" | "open" | "retrying";

export interface EventStreamOptions {
  url?: string;
  factory?: EventSourceFactory;
  minBackoffMs?: number;
  maxBackoffMs?: number;
}

const CLOSED = 2;

/**
 * Client for the kernel's server-sent event stream, GET /api/kernel/events.
 *
 * Wire format: each SSE message's data is JSON {type: "trade.closed@1", seq?, ts?, payload, to}. `to`
 * lists the plugins the kernel lets receive the event (manifest listen + grants, e.g. a
 * `read:trades{accounts=[..]}` filter); a subscription made for a plugin gets only events addressed to
 * it, and an event without `to` reaches no plugin. Handlers never see `to`.
 * The stream connects while there is at least one subscriber and closes when there is none.
 * The browser's own retry covers dropped connections; when the source gives up (readyState
 * CLOSED, e.g. an HTTP error) the stream reconnects with exponential backoff and jitter.
 */
export class EventStream {
  private readonly url: string;
  private readonly factory: EventSourceFactory;
  private readonly minBackoff: number;
  private readonly maxBackoff: number;
  private source: EventSourceLike | null = null;
  private subs = new Set<{ ref: EventRef; handler: (ev: KernelEvent) => void; plugin?: string }>();
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private attempt = 0;
  private statusListeners = new Set<(s: StreamStatus) => void>();
  private _status: StreamStatus = "idle";

  constructor(opts: EventStreamOptions = {}) {
    this.url = opts.url ?? "/api/kernel/events";
    this.factory = opts.factory ?? ((url) => new EventSource(url, { withCredentials: true }));
    this.minBackoff = opts.minBackoffMs ?? 1000;
    this.maxBackoff = opts.maxBackoffMs ?? 30_000;
  }

  get status(): StreamStatus {
    return this._status;
  }

  onStatus(l: (s: StreamStatus) => void): Dispose {
    this.statusListeners.add(l);
    return () => this.statusListeners.delete(l);
  }

  /**
   * Subscribes to an already-resolved event (the listen check happens in the caller). With `plugin`, only
   * events the kernel addressed to that plugin are delivered.
   */
  subscribe(ref: EventRef, handler: (ev: KernelEvent) => void, plugin?: string): Dispose {
    const sub = { ref, handler, plugin };
    this.subs.add(sub);
    this.ensure();
    return () => {
      this.subs.delete(sub);
      if (this.subs.size === 0) this.stop();
    };
  }

  /** Feeds a message as if it came from the server (used by the demo and by tests). */
  dispatch(raw: unknown) {
    const full = toKernelEvent(raw);
    if (!full) return;
    const { to, ...ev } = full;
    for (const s of [...this.subs]) {
      if (!eventMatches(s.ref, ev.type)) continue;
      if (s.plugin !== undefined && !to?.includes(s.plugin)) continue;
      try {
        s.handler({ ...ev });
      } catch (err) {
        console.error("[plugin] event handler failed", err);
      }
    }
  }

  private setStatus(s: StreamStatus) {
    if (s === this._status) return;
    this._status = s;
    for (const l of [...this.statusListeners]) l(s);
  }

  private ensure() {
    if (this.source || this.retryTimer) return;
    this.connect();
  }

  private connect() {
    this.retryTimer = null;
    this.setStatus("connecting");
    let src: EventSourceLike;
    try {
      src = this.factory(this.url);
    } catch {
      this.scheduleRetry();
      return;
    }
    this.source = src;
    src.onopen = () => {
      this.attempt = 0;
      this.setStatus("open");
    };
    src.onmessage = (m) => {
      let data: unknown;
      try {
        data = typeof m.data === "string" ? JSON.parse(m.data) : m.data;
      } catch {
        return;
      }
      this.dispatch(data);
    };
    src.onerror = () => {
      if (this.source !== src) return;
      if (src.readyState === CLOSED) {
        src.close();
        this.source = null;
        this.scheduleRetry();
      } else {
        this.setStatus("retrying");
      }
    };
  }

  private scheduleRetry() {
    if (this.subs.size === 0) {
      this.setStatus("idle");
      return;
    }
    const base = Math.min(this.maxBackoff, this.minBackoff * 2 ** this.attempt++);
    const delay = base / 2 + Math.random() * (base / 2);
    this.setStatus("retrying");
    this.retryTimer = setTimeout(() => this.connect(), delay);
  }

  private stop() {
    if (this.retryTimer) clearTimeout(this.retryTimer);
    this.retryTimer = null;
    this.source?.close();
    this.source = null;
    this.attempt = 0;
    this.setStatus("idle");
  }
}

export function toKernelEvent(raw: unknown): KernelEvent | null {
  if (!raw || typeof raw !== "object") return null;
  const r = raw as Record<string, unknown>;
  const ref = parseEvent(r.type);
  if (!ref) return null;
  return {
    type: r.type as string,
    name: ref.name,
    version: ref.version ?? 1,
    seq: typeof r.seq === "number" ? r.seq : undefined,
    ts: typeof r.ts === "number" ? r.ts : undefined,
    payload: r.payload,
    to: Array.isArray(r.to) ? r.to.filter((x): x is string => typeof x === "string") : undefined,
  };
}

/** An in-memory EventSource for tests and the dev harness: `MockEventSource.factory` plugs into EventStream. */
export class MockEventSource implements EventSourceLike {
  static readonly instances: MockEventSource[] = [];
  static factory: EventSourceFactory = (url) => new MockEventSource(url);
  static latest(): MockEventSource | undefined {
    return MockEventSource.instances[MockEventSource.instances.length - 1];
  }

  readyState = 0;
  onopen: ((ev: Event) => unknown) | null = null;
  onmessage: ((ev: MessageEvent) => unknown) | null = null;
  onerror: ((ev: Event) => unknown) | null = null;

  constructor(readonly url: string) {
    MockEventSource.instances.push(this);
    queueMicrotask(() => this.open());
  }

  open() {
    if (this.readyState === CLOSED) return;
    this.readyState = 1;
    this.onopen?.(new Event("open"));
  }

  emit(type: string, payload: unknown, extra: { seq?: number; ts?: number; to?: string[] } = {}) {
    if (this.readyState !== 1) return;
    this.onmessage?.(new MessageEvent("message", { data: JSON.stringify({ type, payload, ...extra }) }));
  }

  /** Simulates a failure; `fatal` means the browser gave up (readyState CLOSED). */
  fail(fatal = true) {
    this.readyState = fatal ? CLOSED : 0;
    this.onerror?.(new Event("error"));
  }

  close() {
    this.readyState = CLOSED;
  }
}
