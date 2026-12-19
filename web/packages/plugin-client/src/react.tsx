import { Component, createContext, useCallback, useContext, useEffect, useRef, useSyncExternalStore, type ErrorInfo, type ReactNode } from "react";
import type { PluginRuntime } from "./ctx";
import type { HostEnv } from "./env";
import type { RemoteState } from "./remote";
import type { KernelEvent, PluginCtx } from "./types";

/** Set by the host (in-page) or the sandbox runtime around every contribution of a plugin. */
export const PluginRuntimeContext = createContext<PluginRuntime | null>(null);

function useRuntime(): PluginRuntime {
  const rt = useContext(PluginRuntimeContext);
  if (!rt) throw new Error("plugin hooks only work inside a plugin's slot component");
  return rt;
}

/** The host's lang, theme and tokens; re-renders when they change. */
export function useHostEnv(): HostEnv {
  const { env } = useRuntime();
  return useSyncExternalStore(env.subscribe, env.get);
}

/** The plugin's ctx. Components that read ctx.lang or ctx.theme re-render when the host changes them. */
export function usePlugin(): PluginCtx {
  const rt = useRuntime();
  useSyncExternalStore(rt.env.subscribe, rt.env.get);
  return rt.ctx;
}

/** Translator bound to the current language. */
export function useT(): PluginCtx["t"] {
  const ctx = usePlugin();
  const { lang } = useHostEnv();
  return useCallback((key: string, vars?: Record<string, string | number>) => ctx.t(key, vars), [ctx, lang]);
}

export interface UseRemoteOptions {
  /** Cache key; default method + args. ctx.invalidate(key) or ctx.invalidate(method) refetches. */
  key?: string;
  /** Skip the call while false. */
  enabled?: boolean;
}

export interface UseRemoteResult<T> extends RemoteState<T> {
  refresh(): void;
}

/** Calls the plugin's own backend and caches the reply per plugin (per frame in a sandbox). */
export function useRemote<T = unknown>(method: string, args?: unknown, opts: UseRemoteOptions = {}): UseRemoteResult<T> {
  const { cache } = useRuntime();
  const key = cache.keyOf(method, args, opts.key);
  const enabled = opts.enabled ?? true;
  const argsRef = useRef(args);
  argsRef.current = args;
  const subscribe = useCallback(
    (l: () => void) => (enabled ? cache.subscribe(key, method, argsRef.current, l) : () => {}),
    [cache, key, method, enabled],
  );
  const state = useSyncExternalStore(subscribe, () => cache.snapshot(key));
  const refresh = useCallback(() => cache.refresh(key), [cache, key]);
  return { ...(state as RemoteState<T>), refresh };
}

/** Subscribes to a kernel event for the life of the component. */
export function useEvent<P = unknown>(event: string, handler: (payload: P, ev: KernelEvent<P>) => void): void {
  const ctx = usePlugin();
  const ref = useRef(handler);
  ref.current = handler;
  useEffect(() => ctx.on<P>(event, (p, ev) => ref.current(p, ev)), [ctx, event]);
}

interface BoundaryProps {
  name: string;
  onError?: (err: unknown, info?: ErrorInfo) => void;
  children: ReactNode;
}

/** Keeps one contribution's crash local: it shows a small note instead of blanking the page. */
export class ContributionBoundary extends Component<BoundaryProps, { error: unknown }> {
  state = { error: null as unknown };
  static getDerivedStateFromError(error: unknown) {
    return { error: error ?? new Error("unknown error") };
  }
  componentDidCatch(error: unknown, info: ErrorInfo) {
    this.props.onError?.(error, info);
  }
  render() {
    if (this.state.error) return <PluginFailed name={this.props.name} />;
    return this.props.children;
  }
}

export function PluginFailed({ name, text, onRetry, retryLabel = "Try again" }: { name: string; text?: string; onRetry?: () => void; retryLabel?: string }) {
  // `text` carries "{name}" where the plugin's name goes (the host's wording, in the page's language).
  const [before, after] = (text ?? "Plugin {name} failed to show this part.").split("{name}");
  return (
    <div className="sp-plugin-failed" role="note" data-plugin-failed="">
      <span className="sp-plugin-failed-text">
        {before}
        <b>{name}</b>
        {after}
      </span>
      {onRetry && (
        <button type="button" className="sp-btn sp-secondary sp-small" onClick={onRetry}>
          {retryLabel}
        </button>
      )}
    </div>
  );
}
