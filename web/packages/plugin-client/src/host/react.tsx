import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { ContributionBoundary, PluginFailed, PluginRuntimeContext } from "../react";
import type { FrameRecord } from "./bridge";
import type { PluginHost, PluginStatus } from "./PluginHost";
import type { Contribution } from "./slots";
import type { DialogRequest } from "./ui";

const HostContext = createContext<PluginHost | null>(null);

export interface PluginHostProviderProps {
  host: PluginHost;
  /** Render plugin dialogs and toasts (default true). */
  overlay?: boolean;
  /** Render plugin toasts here (default true); false when the page shows them in its own toast stack
   * (subscribe to host.ui for them). */
  toasts?: boolean;
  children?: ReactNode;
}

export function PluginHostProvider({ host, overlay = true, toasts = true, children }: PluginHostProviderProps) {
  return (
    <HostContext.Provider value={host}>
      {children}
      {overlay && <HostOverlay toasts={toasts} />}
    </HostContext.Provider>
  );
}

export function usePluginHost(): PluginHost {
  const h = useContext(HostContext);
  if (!h) throw new Error("wrap the app in <PluginHostProvider host={...}>");
  return h;
}

export function usePluginStatuses(): PluginStatus[] {
  const host = usePluginHost();
  return useSyncExternalStore(host.subscribe, host.statuses);
}

/** The contributions to a slot as data (for menus and tabs built from them), in order. */
export function useSlotList(name: string): readonly Contribution[] {
  const host = usePluginHost();
  const subscribe = useCallback((l: () => void) => host.slots.subscribe(name, l), [host, name]);
  return useSyncExternalStore(subscribe, () => host.slots.list(name));
}

/** The contributions of enabled plugins to a slot, in order, each behind its own error boundary. */
export function useSlot(name: string, props?: Record<string, unknown>, filter?: (c: Contribution) => boolean): ReactNode[] {
  const host = usePluginHost();
  const list = useSlotList(name);
  return list.filter((c) => !filter || filter(c)).map((c) => <ContributionView key={c.id} host={host} c={c} props={props ?? EMPTY_PROPS} />);
}

export interface SlotProps {
  name: string;
  props?: Record<string, unknown>;
  /** Shown when no plugin contributes. */
  fallback?: ReactNode;
  /** When given, the contributions are wrapped in a <div> with this class. */
  className?: string;
  /** Render only some contributions (a page picked from `nav.page`, a tab from `ai.tab`). */
  filter?: (c: Contribution) => boolean;
}

export function Slot({ name, props, fallback = null, className, filter }: SlotProps) {
  const items = useSlot(name, props, filter);
  if (items.length === 0) return <>{fallback}</>;
  return className ? (
    <div className={className} data-slot={name}>
      {items}
    </div>
  ) : (
    <>{items}</>
  );
}

const EMPTY_PROPS: Record<string, unknown> = Object.freeze({}) as Record<string, unknown>;

function ContributionView({ host, c, props }: { host: PluginHost; c: Contribution; props: Record<string, unknown> }) {
  const name = host.displayName(c.pluginId);
  const C = c.component;
  return (
    <ContributionBoundary name={name} onError={(err) => host.reportFailure(c.pluginId, err)}>
      {c.sandbox ? (
        <RetryableFrame host={host} c={c} name={name} props={props} />
      ) : C && c.runtime ? (
        <PluginRuntimeContext.Provider value={c.runtime}>
          <C {...props} />
        </PluginRuntimeContext.Provider>
      ) : null}
    </ContributionBoundary>
  );
}

const MAX_PROPS_BYTES = 256 * 1024;

/** Slot props cross into a frame as JSON: functions and other non-JSON values are dropped. */
export function frameProps(props: Record<string, unknown>): string {
  try {
    const s = JSON.stringify(props, (_k, v) => (typeof v === "function" || typeof v === "symbol" || typeof v === "bigint" ? undefined : v)) ?? "{}";
    return s.length <= MAX_PROPS_BYTES ? s : "{}";
  } catch {
    return "{}";
  }
}

/** A sandboxed contribution that can be started again after it failed (a new frame each time). */
function RetryableFrame(p: { host: PluginHost; c: Contribution; name: string; props: Record<string, unknown> }) {
  const [round, setRound] = useState(0);
  return <SandboxFrame key={round} {...p} onRetry={() => setRound((n) => n + 1)} />;
}

/** A frame that has not said hello and sized itself by then is reported as failed. */
const FRAME_TIMEOUT_MS = 15_000;

/**
 * One sandboxed contribution: its own frame, running the plugin's apply in render mode and
 * rendering only this contribution. Height follows the content (ResizeObserver in the frame).
 */
function SandboxFrame({ host, c, name, props, onRetry }: { host: PluginHost; c: Contribution; name: string; props: Record<string, unknown>; onRetry: () => void }) {
  const ref = useRef<HTMLIFrameElement>(null);
  const rec = useRef<FrameRecord | null>(null);
  const [height, setHeight] = useState<number | null>(null);
  const [failed, setFailed] = useState(false);
  const json = useMemo(() => frameProps(props), [props]);
  const jsonRef = useRef(json);
  jsonRef.current = json;
  const loads = useRef(0);

  useLayoutEffect(() => {
    const iframe = ref.current;
    if (!iframe) return;
    const r = host.attachRenderFrame(iframe, {
      pluginId: c.pluginId,
      target: { name: c.name, key: c.key },
      hooks: {
        getProps: () => JSON.parse(jsonRef.current),
        onResize: setHeight,
        onError: (msg) => {
          host.detachFrame(r);
          setFailed(true);
          host.reportFailure(c.pluginId, new Error(msg));
        },
      },
    });
    rec.current = r;
    return () => {
      host.detachFrame(r);
      rec.current = null;
    };
  }, [host, c.pluginId, c.name, c.key]);

  useEffect(() => {
    const r = rec.current;
    if (r?.hello) host.bridge.push(r, { v: 1, push: "props", props: JSON.parse(json) });
  }, [host, json]);

  // Until the frame has drawn and sized itself, a placeholder holds its place; a frame that never gets there
  // is shown as failed, with a retry.
  const ready = height !== null;
  useEffect(() => {
    if (ready || failed) return;
    const t = setTimeout(() => {
      if (rec.current) host.detachFrame(rec.current);
      setFailed(true);
      host.reportFailure(c.pluginId, new Error("the plugin's frame did not answer"));
    }, FRAME_TIMEOUT_MS);
    return () => clearTimeout(t);
  }, [ready, failed, host, c.pluginId]);

  const s = host.ui.strings;
  if (failed) return <PluginFailed name={name} text={s.failed} onRetry={onRetry} retryLabel={s.retry} />;
  return (
    <div className={ready ? "sp-plugin-slot sp-ready" : "sp-plugin-slot"} aria-busy={!ready}>
      {!ready && (
        <div className="sp-plugin-skel" aria-hidden="true">
          <span className="sp-skel sp-skel-text" style={{ width: "42%" }} />
          <span className="sp-skel sp-skel-text" style={{ width: "88%" }} />
          <span className="sp-skel sp-skel-text" style={{ width: "64%" }} />
        </div>
      )}
      {!ready && <span className="sp-sr">{s.loading.split("{name}").join(name)}</span>}
    <iframe
      ref={ref}
      className="sp-plugin-frame"
      title={`${name}: ${c.name}`}
      sandbox="allow-scripts"
      referrerPolicy="no-referrer"
      srcDoc={host.frameSrcdoc}
      data-plugin={c.pluginId}
      style={{ height: height ?? 96, colorScheme: host.env.get().theme }}
      onLoad={() => {
        if (++loads.current > 1) {
          // The srcdoc loads once; a second load means the plugin navigated its frame.
          if (rec.current) host.detachFrame(rec.current);
          setFailed(true);
          host.reportFailure(c.pluginId, new Error("the plugin's frame navigated away"));
        }
      }}
    />
    </div>
  );
}

/** Plugin dialogs and toasts. Rendered by <PluginHostProvider> unless overlay={false}. */
export function HostOverlay({ toasts = true }: { toasts?: boolean } = {}) {
  const host = usePluginHost();
  const st = useSyncExternalStore(host.ui.subscribe, host.ui.get);
  if (typeof document === "undefined") return null;
  const d = st.dialogs[0];
  return createPortal(
    <>
      {d && <DialogView key={d.id} d={d} from={host.ui.strings.from} onPick={(v) => host.ui.resolve(d.id, v)} />}
      {toasts && st.toasts.length > 0 && (
        <div className="sp-toasts" role="status" aria-live="polite">
          {st.toasts.map((t) => (
            <div key={t.id} className={`sp-toast sp-${t.kind}`} onClick={() => host.ui.dismissToast(t.id)}>
              <span className="sp-toast-from">{t.pluginName}</span>
              {t.text}
            </div>
          ))}
        </div>
      )}
    </>,
    document.body,
  );
}

function DialogView({ d, from, onPick }: { d: DialogRequest; from: string; onPick: (v: string | null) => void }) {
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    box.current?.querySelector<HTMLButtonElement>("button:last-of-type")?.focus();
    const k = (e: KeyboardEvent) => e.key === "Escape" && onPick(null);
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, [onPick]);
  const paras = d.body.split(/\n\s*\n/).filter((p) => p.trim());
  return (
    <div className="sp-overlay" onMouseDown={(e) => e.target === e.currentTarget && onPick(null)}>
      <div ref={box} className="sp-dialog" role="dialog" aria-modal="true" aria-labelledby={`sp-dlg-${d.id}`} data-plugin={d.pluginId}>
        <div className="sp-dialog-from">
          {from} <b>{d.pluginName}</b>
        </div>
        <h2 id={`sp-dlg-${d.id}`}>{d.title}</h2>
        {paras.map((p, i) => (
          <p key={i} style={{ whiteSpace: "pre-wrap" }}>
            {p}
          </p>
        ))}
        {d.kind === "open" && d.url && (
          <>
            <div className="sp-dialog-host" data-open-host="">
              {d.url.hostname}
            </div>
            <div className="sp-dialog-url">{d.url.href}</div>
          </>
        )}
        <div className="sp-dialog-actions">
          {d.actions.map((a) => (
            <button key={a.id} type="button" className={`sp-btn${a.kind && a.kind !== "primary" ? ` sp-${a.kind}` : ""}`} onClick={() => onPick(a.id)}>
              {a.label}
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}
