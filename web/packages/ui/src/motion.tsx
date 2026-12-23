// Loading states and the little motion SealPilot uses: skeletons shaped like what is coming, a spinner, a
// button that keeps its width while busy, a progress bar, the top-of-page bar, a fade, a one-time stagger,
// a flash on a changed value, and empty and error states. Styles in motion.css; prefers-reduced-motion
// turns every animation off there. Strings come in as props (the host passes its language).
import { useCallback, useEffect, useRef, useState, type CSSProperties, type HTMLAttributes, type ReactNode } from "react";
import { useDelayedLoading } from "./delayed";
import { useActivity } from "./activity";

const cx = (...parts: (string | false | null | undefined)[]) => parts.filter(Boolean).join(" ");
const len = (v: number | string | undefined) => (typeof v === "number" ? `${v}px` : v);

// ---- skeletons -----------------------------------------------------------------------------------------------

export interface SkeletonProps extends HTMLAttributes<HTMLSpanElement> {
  width?: number | string;
  height?: number | string;
  /** text: a line of text at the current font size; block: a box; circle: an avatar or logo. */
  shape?: "text" | "block" | "circle";
}

/** One placeholder shape with a slow shimmer. Hidden from screen readers; wrap a group in <Loading>. */
export function Skeleton({ width, height, shape = "text", className, style, ...rest }: SkeletonProps) {
  return <span aria-hidden="true" className={cx("sp-skel", `sp-skel-${shape}`, className)} style={{ width: len(width), height: len(height), ...style }} {...rest} />;
}

/** Lines of text; the last one shorter, as a paragraph ends. */
export function SkeletonText({ lines = 3, widths, size, className }: { lines?: number; widths?: (number | string)[]; size?: number; className?: string }) {
  const w = (i: number) => widths?.[i] ?? (i === lines - 1 && lines > 1 ? "62%" : "100%");
  return (
    <span className={cx("sp-skel-lines", className)} aria-hidden="true" style={size ? ({ fontSize: size } as CSSProperties) : undefined}>
      {Array.from({ length: lines }, (_, i) => (
        <Skeleton key={i} width={w(i)} />
      ))}
    </span>
  );
}

export function SkeletonBlock({ height = 120, width = "100%", className }: { height?: number | string; width?: number | string; className?: string }) {
  return <Skeleton shape="block" width={width} height={height} className={className} />;
}

/** Rows for a table whose header is already drawn: `<tbody><SkeletonRows rows={6} cols={8} /></tbody>`. */
export function SkeletonRows({ rows = 5, cols, numeric = [] }: { rows?: number; cols: number; numeric?: number[] }) {
  return (
    <>
      {Array.from({ length: rows }, (_, r) => (
        <tr key={r} className="sp-skel-row" aria-hidden="true">
          {Array.from({ length: cols }, (_, c) => (
            <td key={c} className={numeric.includes(c) ? "sp-r" : undefined}>
              {/* Widths vary by row and column so the block reads as a table, not as stripes. */}
              <Skeleton width={`${45 + ((r * 7 + c * 13) % 45)}%`} />
            </td>
          ))}
        </tr>
      ))}
    </>
  );
}

/** A whole table placeholder: header line and rows. */
export function SkeletonTable({ rows = 5, cols = 5 }: { rows?: number; cols?: number }) {
  return (
    <table className="sp-skel-table" aria-hidden="true">
      <thead>
        <tr>
          {Array.from({ length: cols }, (_, c) => (
            <th key={c}>
              <Skeleton width={`${40 + ((c * 17) % 35)}%`} />
            </th>
          ))}
        </tr>
      </thead>
      <tbody>
        <SkeletonRows rows={rows} cols={cols} />
      </tbody>
    </table>
  );
}

/** A card: a title line, then text lines (and an optional block, for a chart). */
export function SkeletonCard({ lines = 2, block, className, children }: { lines?: number; block?: number; className?: string; children?: ReactNode }) {
  return (
    <div className={cx("sp-skel-card", className)} aria-hidden="true">
      <Skeleton width="38%" className="sp-skel-title" />
      {lines > 0 && <SkeletonText lines={lines} />}
      {block ? <SkeletonBlock height={block} /> : null}
      {children}
    </div>
  );
}

/** A settings card: rows of a label, a line of help, and a switch on the right. */
export function SkeletonSettings({ rows = 5, className }: { rows?: number; className?: string }) {
  return (
    <div className={cx("sp-skel-card sp-skel-settings", className)} aria-hidden="true">
      {Array.from({ length: rows }, (_, i) => (
        <div className="sp-skel-setting" key={i}>
          <span className="sp-skel-lines">
            <Skeleton width={`${30 + ((i * 19) % 30)}%`} />
          </span>
          <Skeleton shape="block" width={38} height={22} />
        </div>
      ))}
    </div>
  );
}

export interface LoadingProps extends HTMLAttributes<HTMLDivElement> {
  /** Read to screen readers ("Loading trades…"); the skeleton inside is hidden from them. */
  label: string;
  /** Wait this long before drawing anything (fast answers show nothing). Default 150 ms; 0 shows at once. */
  delay?: number;
  as?: "div" | "section" | "span" | "tbody";
}

/**
 * A loading region: aria-busy, a hidden label for screen readers, and its skeleton children shown only after
 * `delay`, so a fast answer goes straight from nothing to the page. Keeps its box while waiting, so the
 * layout does not jump when the skeleton appears.
 */
export function Loading({ label, delay = 150, as: Tag = "div", className, children, ...rest }: LoadingProps) {
  const [shown, setShown] = useState(delay <= 0);
  useEffect(() => {
    if (delay <= 0) return;
    const t = setTimeout(() => setShown(true), delay);
    return () => clearTimeout(t);
  }, [delay]);
  return (
    <Tag className={cx("sp-loading", shown ? "sp-loading-on" : "sp-loading-wait", className)} aria-busy="true" {...rest}>
      {Tag === "tbody" ? (
        <tr className="sp-sr">
          <td>{label}</td>
        </tr>
      ) : (
        <span className="sp-sr">{label}</span>
      )}
      {children}
    </Tag>
  );
}

// ---- spinner and busy buttons ----------------------------------------------------------------------------------

/** A small ring in the current text colour. `label` makes it announce itself; without, it is decoration. */
export function Spinner({ size = 14, label, className }: { size?: number; label?: string; className?: string }) {
  return (
    <span className={cx("sp-spinner", className)} role={label ? "status" : undefined} aria-label={label} aria-hidden={label ? undefined : true} style={{ width: size, height: size }}>
      <svg viewBox="0 0 24 24">
        <circle cx="12" cy="12" r="9.5" className="sp-spinner-track" />
        <path d="M12 2.5a9.5 9.5 0 0 1 9.5 9.5" className="sp-spinner-arc" />
      </svg>
    </span>
  );
}

export type ActionState = "idle" | "busy" | "ok" | "error";

/**
 * A button's label that can turn into a spinner (busy), a check (ok) or a cross (error) without the button
 * changing width: all of them sit in the same grid cell and the label keeps the space.
 * `<button disabled={a.busy} aria-busy={a.busy}><BusyLabel state={a.state}>Save</BusyLabel></button>`
 */
export function BusyLabel({ state, children, busyText }: { state: ActionState; children: ReactNode; busyText?: string }) {
  // The spinner waits 150 ms (a fast save shows only the check); the button is disabled meanwhile.
  const spin = useDelayedLoading(state === "busy");
  const showing = state === "busy" ? (spin ? "busy" : "idle") : state;
  return (
    <span className="sp-busy" data-state={showing}>
      <span className="sp-busy-text">{children}</span>
      {showing === "busy" && (
        <span className="sp-busy-mark">
          <Spinner />
          {busyText && <span className="sp-sr">{busyText}</span>}
        </span>
      )}
      {showing === "ok" && (
        <span className="sp-busy-mark sp-busy-ok" aria-hidden="true">
          <svg viewBox="0 0 24 24">
            <path d="m5 12.5 4.2 4L19 7" />
          </svg>
        </span>
      )}
      {showing === "error" && (
        <span className="sp-busy-mark sp-busy-err" aria-hidden="true">
          <svg viewBox="0 0 24 24">
            <path d="M7 7l10 10M17 7 7 17" />
          </svg>
        </span>
      )}
    </span>
  );
}

export interface ActionOptions<T> {
  /** After success: a toast text, or a function of the result (return "" for none). */
  onOk?: (value: T) => void;
  onError?: (e: unknown) => void;
  /** How long the check or cross stays on the button. Default 1600 ms. */
  holdMs?: number;
}

export interface Action<A extends unknown[]> {
  run: (...args: A) => Promise<void>;
  state: ActionState;
  busy: boolean;
}

/**
 * Runs an async action for a button: busy while it runs (a second press is ignored), then ok or error for
 * a moment, then idle. Feedback text (toasts, inline notes) goes in onOk and onError.
 */
export function useAction<A extends unknown[], T>(fn: (...args: A) => Promise<T>, opts: ActionOptions<T> = {}): Action<A> {
  const [state, setState] = useState<ActionState>("idle");
  const fnRef = useRef(fn);
  fnRef.current = fn;
  const optsRef = useRef(opts);
  optsRef.current = opts;
  const running = useRef(false);
  const alive = useRef(true);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
      if (timer.current) clearTimeout(timer.current);
    };
  }, []);
  const run = useCallback(async (...args: A) => {
    if (running.current) return;
    running.current = true;
    if (timer.current) clearTimeout(timer.current);
    setState("busy");
    let end: ActionState;
    try {
      const v = await fnRef.current(...args);
      end = "ok";
      optsRef.current.onOk?.(v);
    } catch (e) {
      end = "error";
      optsRef.current.onError?.(e);
    } finally {
      running.current = false;
    }
    if (!alive.current) return;
    setState(end);
    timer.current = setTimeout(() => alive.current && setState("idle"), optsRef.current.holdMs ?? 1600);
  }, []);
  return { run, state, busy: state === "busy" };
}

// ---- progress -----------------------------------------------------------------------------------------------

export interface ProgressBarProps {
  /** 0 to 1; null for "working, length unknown" (a sliding band). */
  value: number | null;
  /** What is happening, shown above the bar and used as its accessible name. */
  label: ReactNode;
  /** A detail on the right ("2 of 6 years"). */
  detail?: ReactNode;
  className?: string;
  ariaLabel?: string;
}

export function ProgressBar({ value, label, detail, className, ariaLabel }: ProgressBarProps) {
  const pctv = value === null ? undefined : Math.round(Math.max(0, Math.min(1, value)) * 100);
  return (
    <div className={cx("sp-progress", value === null && "sp-progress-indet", className)}>
      <div className="sp-progress-head">
        <span className="sp-progress-label">{label}</span>
        {detail != null && <span className="sp-progress-detail">{detail}</span>}
      </div>
      <div
        className="sp-progress-track"
        role="progressbar"
        aria-label={ariaLabel ?? (typeof label === "string" ? label : undefined)}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={pctv}
      >
        <span className="sp-progress-fill" style={pctv === undefined ? undefined : { width: `${pctv}%` }} />
      </div>
    </div>
  );
}

/**
 * The thin bar along the top of the page while a page opens. It starts when `navKey` changes and finishes
 * once the requests counted by `activity` (the page's fetch helper) have settled. Polls later on never
 * start it.
 */
export function RouteProgress({ navKey }: { navKey: string }) {
  const busy = useActivity() > 0;
  const [phase, setPhase] = useState<"idle" | "run" | "done">("idle");
  const first = useRef(true);
  useEffect(() => {
    if (first.current) {
      first.current = false;
      if (!busy) return;
    }
    setPhase("run");
  }, [navKey]);
  useEffect(() => {
    if (phase !== "run") return;
    // Give the new page a frame to send its requests before deciding it is done; never longer than 12 s.
    const settle = setTimeout(() => !busy && setPhase("done"), busy ? 12_000 : 90);
    return () => clearTimeout(settle);
  }, [phase, busy]);
  useEffect(() => {
    if (phase !== "done") return;
    const t = setTimeout(() => setPhase("idle"), 420);
    return () => clearTimeout(t);
  }, [phase]);
  // A page that answers in under 150 ms gets no bar at all.
  const visible = useDelayedLoading(phase === "run", { delay: 150, minDuration: 250 });
  const seen = useRef(false);
  if (phase === "idle") seen.current = false;
  if (visible) seen.current = true;
  if (phase === "run" && visible) return <div className="sp-route-bar" aria-hidden="true" />;
  // Shown this time: run it to the end and fade it, rather than cutting it off.
  if (phase === "done" && seen.current) return <div className="sp-route-bar sp-route-done" aria-hidden="true" />;
  return null;
}

// ---- fades, stagger, flash ----------------------------------------------------------------------------------

/** Fades (and lifts a few pixels) in when mounted. Re-renders do not replay it. */
export function FadeIn({ as: Tag = "div", slide = false, className, ...rest }: HTMLAttributes<HTMLElement> & { as?: "div" | "section" | "span" | "li"; slide?: boolean }) {
  return <Tag className={cx(slide ? "sp-slide-in" : "sp-fade-in", className)} {...rest} />;
}

/**
 * "sp-stagger" for a list's container on its first load only: the children come in one after another. Once
 * they are in, the class goes, so later items (live updates, a new alert) just appear.
 */
export function useStaggerOnce(ready: boolean, ms = 900): string {
  const [phase, setPhase] = useState<"wait" | "on" | "off">("wait");
  useEffect(() => {
    if (!ready || phase !== "wait") return;
    setPhase("on");
  }, [ready, phase]);
  useEffect(() => {
    if (phase !== "on") return;
    const t = setTimeout(() => setPhase("off"), ms);
    return () => clearTimeout(t);
  }, [phase, ms]);
  return phase === "off" ? "" : "sp-stagger";
}

/**
 * Wraps a live number: when `value` changes (not on first render) the text gets a brief tint, up in the
 * profit colour, down in the loss colour. `invert` for a number where going up is bad.
 */
export function Flash({ value, children, className, invert = false }: { value: number | null | undefined; children: ReactNode; className?: string; invert?: boolean }) {
  const text = typeof children === "string" ? children : undefined;
  const prev = useRef(value);
  const prevText = useRef(text);
  const [n, setN] = useState(0);
  const [dir, setDir] = useState<"up" | "down">("up");
  useEffect(() => {
    const before = prev.current;
    const beforeText = prevText.current;
    prev.current = value;
    prevText.current = text;
    if (before == null || value == null || before === value) return;
    if (text !== undefined && beforeText === text) return;
    setDir(value > before !== invert ? "up" : "down");
    setN((x) => x + 1);
  }, [value, text, invert]);
  // A new key restarts the animation on every change.
  return (
    <span key={n} className={cx("sp-flash", n > 0 && `sp-flash-${dir}`, className)}>
      {children}
    </span>
  );
}

// ---- empty and error ----------------------------------------------------------------------------------------

export interface EmptyStateProps {
  title: ReactNode;
  body?: ReactNode;
  /** A button or link: what to do next. */
  action?: ReactNode;
  icon?: ReactNode;
  className?: string;
  compact?: boolean;
}

/** Nothing here yet, and what to do about it. */
export function EmptyState({ title, body, action, icon, className, compact }: EmptyStateProps) {
  return (
    <div className={cx("sp-empty-state", compact && "sp-compact", className)}>
      {icon ? <span className="sp-state-icon">{icon}</span> : <EmptyMark />}
      <div className="sp-state-text">
        <p className="sp-state-title">{title}</p>
        {body && <p className="sp-state-body">{body}</p>}
      </div>
      {action && <div className="sp-state-action">{action}</div>}
    </div>
  );
}

export interface ErrorStateProps {
  title: ReactNode;
  /** What went wrong, as the server said it. */
  detail?: ReactNode;
  onRetry?: () => unknown;
  retryLabel?: string;
  className?: string;
  compact?: boolean;
}

/** A request failed: what happened, and a retry button that spins while it runs. */
export function ErrorState({ title, detail, onRetry, retryLabel = "Try again", className, compact }: ErrorStateProps) {
  const retry = useAction(async () => {
    await onRetry?.();
  });
  return (
    <div className={cx("sp-error-state", compact && "sp-compact", className)} role="alert">
      <span className="sp-state-icon sp-state-icon-err" aria-hidden="true">
        <svg viewBox="0 0 24 24">
          <path d="M12 3.5 21.5 20h-19z" />
          <path d="M12 10v4.5M12 17.2v.1" />
        </svg>
      </span>
      <div className="sp-state-text">
        <p className="sp-state-title">{title}</p>
        {detail && <p className="sp-state-body">{detail}</p>}
      </div>
      {onRetry && (
        <div className="sp-state-action">
          <button type="button" className="sp-btn sp-secondary sp-small" onClick={() => void retry.run()} disabled={retry.busy} aria-busy={retry.busy}>
            <BusyLabel state={retry.state === "ok" ? "idle" : retry.state}>{retryLabel}</BusyLabel>
          </button>
        </div>
      )}
    </div>
  );
}

/** "Refreshing…" beside a heading while data already on screen is being fetched again. */
export function Refreshing({ active, label }: { active: boolean; label: string }) {
  const shown = useDelayedLoading(active);
  return (
    <span className={cx("sp-refreshing", shown && "on")} aria-live="polite">
      {shown && (
        <>
          <Spinner size={12} />
          <span>{label}</span>
        </>
      )}
    </span>
  );
}

/** Soundings: three nested arcs, the empty-state mark (a quiet sea, nothing on the chart yet). */
function EmptyMark() {
  return (
    <span className="sp-state-icon" aria-hidden="true">
      <svg viewBox="0 0 24 24">
        <path d="M3 15c3-2.4 6-2.4 9 0s6 2.4 9 0" />
        <path d="M3 10c3-2.4 6-2.4 9 0s6 2.4 9 0" opacity=".55" />
      </svg>
    </span>
  );
}
