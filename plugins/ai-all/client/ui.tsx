// Shared look of the AI page's tabs and settings: line icons, a spinner, skeletons, empty and error states, a busy
// button and a sparkline. Each plugin bundles what it uses (re-exported from kit.tsx). Strings these parts need
// themselves come from KIT_STRINGS, so the plugins' own bundles don't each have to carry them.
import { Spinner as UiSpinner } from "@sealpilot/ui";
import { useHostEnv } from "@sealpilot/plugin-client";
import { useCallback, type ButtonHTMLAttributes, type ReactNode } from "react";
import { sparkPath } from "./spark";
import "./ui.css";

export { sparkPath };

const KIT_STRINGS: Record<"en" | "zh", Record<string, string>> = {
  en: {
    kRetry: "Try again",
    kLoading: "Loading",
    kSaving: "Saving",
    kSaved: "Saved",
    kUsage30: "{n} requests in 30 days",
    kNoUsage: "Not used in the last 30 days",
    kErrTitle: "Couldn't load this",
  },
  zh: {
    kRetry: "重试",
    kLoading: "加载中",
    kSaving: "保存中",
    kSaved: "已保存",
    kUsage30: "近 30 天 {n} 次请求",
    kNoUsage: "近 30 天未使用",
    kErrTitle: "没能加载",
  },
};

/** The kit's own strings, in the page's language. */
export function useKt() {
  const { lang } = useHostEnv();
  return useCallback(
    (key: string, vars?: Record<string, string | number>) => {
      let s = KIT_STRINGS[lang === "zh" ? "zh" : "en"][key] ?? key;
      for (const [k, v] of Object.entries(vars ?? {})) s = s.replaceAll(`{${k}}`, String(v));
      return s;
    },
    [lang],
  );
}

// ---------- icons (24-unit grid, 1.75 stroke, like web/src/icons.tsx) ----------

const PATHS: Record<string, ReactNode> = {
  chat: <path d="M4 5h16v11H9l-5 4z" />,
  coach: (
    <>
      <path d="M4 7h10M18 7h2M4 17h4M12 17h8" />
      <circle cx="16" cy="7" r="2" />
      <circle cx="10" cy="17" r="2" />
    </>
  ),
  precedent: (
    <>
      <path d="M3 12a9 9 0 1 0 3-6.7" />
      <path d="M3 4v5h5" />
      <path d="M12 8v4l3 2" />
    </>
  ),
  mind: <path d="M12 20s-7-4.4-7-10a4 4 0 0 1 7-2.6A4 4 0 0 1 19 10c0 5.6-7 10-7 10z" />,
  review: (
    <>
      <path d="M6 3h9l4 4v14H6z" />
      <path d="M9 12h7M9 16h5" />
    </>
  ),
  daily: (
    <>
      <circle cx="12" cy="12" r="4" />
      <path d="M12 3v2M12 19v2M3 12h2M19 12h2M5.6 5.6l1.4 1.4M17 17l1.4 1.4M5.6 18.4 7 17M17 7l1.4-1.4" />
    </>
  ),
  weekly: (
    <>
      <rect x="4" y="5" width="16" height="15" rx="2" />
      <path d="M4 10h16M9 3v4M15 3v4" />
    </>
  ),
  alert: (
    <>
      <path d="M6 16V11a6 6 0 0 1 12 0v5l1.5 2h-15z" />
      <path d="M10 21h4" />
    </>
  ),
  settings: (
    <>
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" />
    </>
  ),
  plug: (
    <>
      <path d="M9 3v5M15 3v5M6 8h12v3a6 6 0 0 1-12 0z" />
      <path d="M12 17v4" />
    </>
  ),
  eye: (
    <>
      <path d="M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12z" />
      <circle cx="12" cy="12" r="3" />
    </>
  ),
  eyeOff: (
    <>
      <path d="M10.6 5.1A10 10 0 0 1 12 5c6.4 0 10 7 10 7a17 17 0 0 1-2.4 3.3M6.6 6.6A17 17 0 0 0 2 12s3.6 7 10 7a9.7 9.7 0 0 0 5.4-1.6" />
      <path d="M9.9 9.9a3 3 0 0 0 4.2 4.2M3 3l18 18" />
    </>
  ),
  check: <path d="m5 12.5 4.5 4.5L19 7.5" />,
  x: <path d="M6 6l12 12M18 6 6 18" />,
  alertCircle: (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M12 7.5v5.5M12 16.5h.01" />
    </>
  ),
  moon: <path d="M20 14.5A8 8 0 0 1 9.5 4 8 8 0 1 0 20 14.5z" />,
  hrv: <path d="M3 12h3l2-5 3 10 3-7 2 2h5" />,
  heart: <path d="M12 20s-7-4.4-7-10a4 4 0 0 1 7-2.6A4 4 0 0 1 19 10c0 5.6-7 10-7 10z" />,
  steps: (
    <>
      <path d="M7 4c1.7 0 2.5 1.8 2.5 4S8.6 12 7 12s-2.5-1.7-2.5-4S5.3 4 7 4zM5 15h4v2a2 2 0 0 1-4 0z" />
      <path d="M17 8c1.7 0 2.5 1.8 2.5 4s-.9 4-2.5 4-2.5-1.7-2.5-4S15.3 8 17 8zM15 19h4v.5a2 2 0 0 1-4 0z" />
    </>
  ),
  chevron: <path d="m9 6 6 6-6 6" />,
  undo: (
    <>
      <path d="M9 14 4 9l5-5" />
      <path d="M4 9h10.5a5.5 5.5 0 0 1 0 11H11" />
    </>
  ),
  arrow: <path d="M5 12h14M13 6l6 6-6 6" />,
  sparkle: <path d="M12 3v4M12 17v4M3 12h4M17 12h4M6 6l2.5 2.5M15.5 15.5 18 18M6 18l2.5-2.5M15.5 8.5 18 6" />,
  inbox: (
    <>
      <path d="M3 13h5l1.5 3h5l1.5-3h5" />
      <path d="M5.5 5h13L21 13v6H3v-6z" />
    </>
  ),
};

export type IconName = keyof typeof PATHS;

export function AiIcon({ name, size = 18 }: { name: string; size?: number }) {
  return (
    <svg className="ai-icon" width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.75} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      {PATHS[name] ?? PATHS.sparkle}
    </svg>
  );
}

// ---------- loading ----------

/** The shared spinner (@sealpilot/ui): same size and ring, and it stops under reduced motion like the rest. */
export function Spinner({ size = 14, label }: { size?: number; label?: string }) {
  return <UiSpinner size={size} label={label} className="ai-spin-kit" />;
}

/** A button that shows a spinner (and stays the same width class) while `busy`. */
export function BusyButton({ busy, children, className, disabled, ...rest }: ButtonHTMLAttributes<HTMLButtonElement> & { busy?: boolean }) {
  return (
    <button {...rest} className={[className, "ai-busy-btn", busy ? "is-busy" : ""].filter(Boolean).join(" ")} disabled={disabled || busy} aria-busy={busy || undefined}>
      {busy && <Spinner />}
      <span>{children}</span>
    </button>
  );
}

/** Grey bars where text will be. */
export function Skeleton({ lines = 3, className }: { lines?: number; className?: string }) {
  return (
    <div className={["ai-skel", className].filter(Boolean).join(" ")} aria-busy="true">
      {Array.from({ length: lines }, (_, i) => (
        <span key={i} className="ai-skel-line" style={{ width: `${[92, 74, 58, 83, 66][i % 5]}%` }} />
      ))}
    </div>
  );
}

/** Card-shaped placeholders for a list that is loading. */
export function SkeletonCards({ n = 2, className }: { n?: number; className?: string }) {
  return (
    <div className={["ai-skel-cards", className].filter(Boolean).join(" ")} aria-busy="true">
      {Array.from({ length: n }, (_, i) => (
        <div key={i} className="ai-skel-card">
          <span className="ai-skel-line" style={{ width: "40%", height: 14 }} />
          <span className="ai-skel-line" style={{ width: "88%" }} />
          <span className="ai-skel-line" style={{ width: "64%" }} />
        </div>
      ))}
    </div>
  );
}

// ---------- empty and error ----------

export function EmptyState({ icon = "inbox", title, text, action, className }: { icon?: string; title?: ReactNode; text?: ReactNode; action?: ReactNode; className?: string }) {
  return (
    <div className={["ai-empty", className].filter(Boolean).join(" ")}>
      <span className="ai-empty-icon">
        <AiIcon name={icon} size={20} />
      </span>
      <div className="ai-empty-body">
        {title && <strong>{title}</strong>}
        {text && <p className="muted small">{text}</p>}
        {action && <div className="ai-empty-action">{action}</div>}
      </div>
    </div>
  );
}

export function ErrorState({ text, onRetry, title, compact }: { text: string; onRetry?: () => void; title?: string; compact?: boolean }) {
  const kt = useKt();
  return (
    <div className={compact ? "ai-error compact" : "ai-error"} role="alert">
      <AiIcon name="alertCircle" size={18} />
      <div>
        {!compact && <strong>{title ?? kt("kErrTitle")}</strong>}
        <p className="small">{text}</p>
      </div>
      {onRetry && (
        <button type="button" className="secondary ai-retry" onClick={onRetry}>
          {kt("kRetry")}
        </button>
      )}
    </div>
  );
}

// ---------- sparkline ----------

/** A small line over days; `null` values leave a gap. The last point gets a dot; every point has a tooltip. */
export function Sparkline({ values, labels, min, max, width = 120, height = 32, className, label, bridge, dots }: { values: (number | null)[]; labels?: string[]; min?: number; max?: number; width?: number; height?: number; className?: string; label?: string; bridge?: boolean; dots?: boolean }) {
  const s = sparkPath(values, width, height, min, max, bridge);
  const last = s.points.at(-1);
  return (
    <svg className={["ai-spark", className].filter(Boolean).join(" ")} viewBox={`0 0 ${width} ${height}`} width={width} height={height} role="img" aria-label={label}>
      {s.area && <path className="ai-spark-area" d={s.area} />}
      <path className="ai-spark-line" d={s.line} />
      {s.points.map((p) => (
        <circle key={p.i} className="ai-spark-hit" cx={p.x} cy={p.y} r={Math.max(4, width / values.length / 2)}>
          <title>{`${labels?.[p.i] ?? ""} ${values[p.i]}`.trim()}</title>
        </circle>
      ))}
      {dots && s.points.slice(0, -1).map((p) => <circle key={`d${p.i}`} className="ai-spark-pt" cx={p.x} cy={p.y} r={1.6} />)}
      {last && <circle className="ai-spark-dot" cx={last.x} cy={last.y} r={2.75} />}
    </svg>
  );
}
