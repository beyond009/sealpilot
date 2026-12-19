import { createContext, useContext, useEffect, useMemo, useRef, useSyncExternalStore, type ReactNode } from "react";
import { createPortal } from "react-dom";

export type ToastKind = "info" | "ok" | "warn" | "error";

export interface ToastInput {
  text: string;
  kind?: ToastKind;
  /** A small line above the text: who it is from (a plugin's name). */
  from?: string;
  /** How long it stays, in ms; 0 keeps it until dismissed. Default by kind: errors 7 s, others 4 s. */
  ms?: number;
}

export interface ToastItem {
  id: number;
  text: string;
  kind: ToastKind;
  from?: string;
  /** Times the same message came again while shown (shown as ×n). */
  repeat: number;
}

export interface ToastQueueOptions {
  /** At most this many on screen; the oldest goes first. Default 4. */
  max?: number;
  /** Default time on screen by kind, in ms. */
  durations?: Partial<Record<ToastKind, number>>;
}

const DURATIONS: Record<ToastKind, number> = { info: 4000, ok: 3500, warn: 6000, error: 7000 };

/**
 * The toasts on screen, without React: stacking, a cap, repeats folded into one, auto-dismiss with
 * pause and resume (while the pointer or focus is on the stack).
 */
export class ToastQueue {
  private items: readonly ToastItem[] = [];
  private listeners = new Set<() => void>();
  private timers = new Map<number, { t: ReturnType<typeof setTimeout> | null; left: number; started: number }>();
  private seq = 0;
  private paused = false;
  private readonly max: number;
  private readonly durations: Record<ToastKind, number>;

  constructor(opts: ToastQueueOptions = {}, private readonly now: () => number = () => Date.now()) {
    this.max = opts.max ?? 4;
    this.durations = { ...DURATIONS, ...opts.durations };
  }

  get = (): readonly ToastItem[] => this.items;
  subscribe = (l: () => void) => {
    this.listeners.add(l);
    return () => {
      this.listeners.delete(l);
    };
  };

  push(input: ToastInput | string): number {
    const t = typeof input === "string" ? { text: input } : input;
    const kind = t.kind ?? "info";
    const ms = t.ms ?? this.durations[kind];
    // The same message again (a button pressed twice): one toast, counted, its time started over.
    const same = this.items.find((x) => x.text === t.text && x.kind === kind && x.from === t.from);
    if (same) {
      this.set(this.items.map((x) => (x === same ? { ...x, repeat: x.repeat + 1 } : x)));
      this.arm(same.id, ms);
      return same.id;
    }
    const id = ++this.seq;
    let next = [...this.items, { id, text: t.text, kind, from: t.from, repeat: 1 }];
    while (next.length > this.max) {
      this.disarm(next[0].id);
      next = next.slice(1);
    }
    this.set(next);
    this.arm(id, ms);
    return id;
  }

  dismiss = (id: number) => {
    this.disarm(id);
    if (this.items.some((x) => x.id === id)) this.set(this.items.filter((x) => x.id !== id));
  };

  clear() {
    for (const id of [...this.timers.keys()]) this.disarm(id);
    this.set([]);
  }

  /** Holds every timer (pointer over the stack, or focus in it); `resume` gives each its time left. */
  pause = () => {
    if (this.paused) return;
    this.paused = true;
    for (const [, x] of this.timers) {
      if (!x.t) continue;
      clearTimeout(x.t);
      x.t = null;
      x.left = Math.max(0, x.left - (this.now() - x.started));
    }
  };

  resume = () => {
    if (!this.paused) return;
    this.paused = false;
    for (const [id, x] of this.timers) this.start(id, x);
  };

  private arm(id: number, ms: number) {
    this.disarm(id);
    if (ms <= 0) return;
    const x = { t: null, left: ms, started: 0 };
    this.timers.set(id, x);
    if (!this.paused) this.start(id, x);
  }

  private start(id: number, x: { t: ReturnType<typeof setTimeout> | null; left: number; started: number }) {
    x.started = this.now();
    x.t = setTimeout(() => this.dismiss(id), x.left);
  }

  private disarm(id: number) {
    const x = this.timers.get(id);
    if (x?.t) clearTimeout(x.t);
    this.timers.delete(id);
  }

  private set(items: readonly ToastItem[]) {
    this.items = items;
    for (const l of this.listeners) l();
  }
}

export interface Toaster {
  (input: ToastInput | string): number;
  ok(text: string, opts?: Omit<ToastInput, "text" | "kind">): number;
  error(text: string, opts?: Omit<ToastInput, "text" | "kind">): number;
  warn(text: string, opts?: Omit<ToastInput, "text" | "kind">): number;
  info(text: string, opts?: Omit<ToastInput, "text" | "kind">): number;
  dismiss(id: number): void;
}

function toaster(q: ToastQueue): Toaster {
  const f = ((input: ToastInput | string) => q.push(input)) as Toaster;
  for (const kind of ["ok", "error", "warn", "info"] as const) f[kind] = (text, opts) => q.push({ ...opts, text, kind });
  f.dismiss = q.dismiss;
  return f;
}

const QueueContext = createContext<ToastQueue | null>(null);
// Outside a provider (a plugin frame, a test) toasts go to a queue nobody shows rather than throwing.
const orphan = new ToastQueue();

/** `const toast = useToast(); toast.ok("Saved")`. */
export function useToast(): Toaster {
  const q = useContext(QueueContext) ?? orphan;
  return useMemo(() => toaster(q), [q]);
}

export interface ToastProviderProps {
  children?: ReactNode;
  /** A queue made elsewhere (to feed it from outside React). */
  queue?: ToastQueue;
  /** Label of the close button, in the page's language. */
  dismissLabel?: string;
}

/** Holds the page's toasts and renders the stack (bottom right; bottom, full width on a phone). */
export function ToastProvider({ children, queue, dismissLabel = "Dismiss" }: ToastProviderProps) {
  const own = useRef<ToastQueue | null>(null);
  const q = queue ?? (own.current ??= new ToastQueue());
  useEffect(() => () => {
    if (!queue) q.clear();
  }, [q, queue]);
  return (
    <QueueContext.Provider value={q}>
      {children}
      <ToastStack queue={q} dismissLabel={dismissLabel} />
    </QueueContext.Provider>
  );
}

const ICON: Record<ToastKind, ReactNode> = {
  ok: <path d="m5 12.5 4.2 4L19 7" />,
  error: (
    <>
      <path d="M12 7.5v5.5" />
      <path d="M12 16.6v.1" />
    </>
  ),
  warn: (
    <>
      <path d="M12 7.5v5.5" />
      <path d="M12 16.6v.1" />
    </>
  ),
  info: <path d="M12 11v6M12 7.4v.1" />,
};

function ToastStack({ queue, dismissLabel }: { queue: ToastQueue; dismissLabel: string }) {
  const items = useSyncExternalStore(queue.subscribe, queue.get, queue.get);
  if (typeof document === "undefined") return null;
  // Two live regions: errors interrupt (assertive), the rest wait their turn (polite). Both always in the
  // document, so screen readers notice what is added to them.
  const region = (assertive: boolean) => (
    <div
      className="sp-toast-region"
      role={assertive ? "alert" : "status"}
      aria-live={assertive ? "assertive" : "polite"}
      aria-atomic="false"
    >
      {items
        .filter((t) => (t.kind === "error") === assertive)
        .map((t) => (
          <div key={t.id} className={`sp-toast sp-${t.kind}`} data-toast={t.kind}>
            <svg className="sp-toast-icon" viewBox="0 0 24 24" aria-hidden="true">
              {ICON[t.kind]}
            </svg>
            <div className="sp-toast-body">
              {t.from && <span className="sp-toast-from">{t.from}</span>}
              <span>
                {t.text}
                {t.repeat > 1 && <span className="sp-toast-repeat"> ×{t.repeat}</span>}
              </span>
            </div>
            <button type="button" className="sp-toast-x" aria-label={dismissLabel} onClick={() => queue.dismiss(t.id)}>
              <svg viewBox="0 0 24 24" aria-hidden="true">
                <path d="M7 7l10 10M17 7 7 17" />
              </svg>
            </button>
          </div>
        ))}
    </div>
  );
  return createPortal(
    <div className="sp-toasts sp-toasts-app" onMouseEnter={queue.pause} onMouseLeave={queue.resume} onFocus={queue.pause} onBlur={queue.resume}>
      {region(true)}
      {region(false)}
    </div>,
    document.body,
  );
}
