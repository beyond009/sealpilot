// The page's plugin host: loads the browser parts of enabled plugins from the kernel and mounts them in slots.
//
// - GET /api/kernel/client-plugins lists them, with the manifest subset, the bundle URL and the sandbox flag.
// - Official plugins run in the page: their bundle is imported as a module from this origin (CSP 'self'); the
//   modules it shares with the page (React, @sealpilot/ui, @sealpilot/plugin-client) come from
//   globalThis.__sealpilot.modules, so hooks share one React.
// - Every other plugin runs in sandboxed frames; its bundle is fetched as text and handed to the host.
// - Services (for `inject`) are the kernel's service kinds.
// Nothing here may break the app: a failed list or bundle is logged and the plugin left out.
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import * as React from "react";
import * as ReactDOM from "react-dom";
import * as ReactDOMClient from "react-dom/client";
import * as jsxRuntime from "react/jsx-runtime";
import * as SealpilotUi from "@sealpilot/ui";
import * as PluginClient from "@sealpilot/plugin-client";
import * as PluginClientHost from "@sealpilot/plugin-client/host";
import { EventStream, MockEventSource, PluginHost, PluginHostProvider } from "@sealpilot/plugin-client/host";
import type { ClientManifest, PluginDefinition } from "@sealpilot/plugin-client";
import "@sealpilot/ui/ui.css";
import "@sealpilot/ui/motion.css";
import { useToast } from "@sealpilot/ui";
import { api } from "../api";
import { dicts, useLang } from "../i18n";
import { demoFailBundle, demoSlowMs } from "../demo/knobs";

export interface ClientPlugin {
  manifest: ClientManifest;
  bundle: string;
  trust: "official" | "reviewed" | "developer";
  inject: string[];
  active: boolean;
}

interface ClientPlugins {
  plugins: ClientPlugin[];
  services: string[];
  dev_mode: boolean;
}

const DEMO = import.meta.env.VITE_DEMO === "1";

function shareModules() {
  const g = globalThis as unknown as { __sealpilot?: { modules?: Record<string, unknown> } };
  g.__sealpilot ??= {};
  g.__sealpilot.modules = {
    react: React,
    "react/jsx-runtime": jsxRuntime,
    "react/jsx-dev-runtime": jsxRuntime,
    "react-dom": ReactDOM,
    "react-dom/client": ReactDOMClient,
    "@sealpilot/ui": SealpilotUi,
    "@sealpilot/plugin-client": PluginClient,
    // Official plugins that host a slot on their own page (sealpilot.trial: trial.section) render the page's
    // <Slot> from here, so it reads the same host.
    "@sealpilot/plugin-client/host": PluginClientHost,
  };
}

/** The demo's knobs: a slow bundle (?slow=1) or a failed one (?failbundle=<id>), to see the host's states. */
async function demoBundle(id: string) {
  if (!DEMO) return;
  const ms = demoSlowMs();
  if (ms) await new Promise((r) => setTimeout(r, ms));
  if (demoFailBundle() === id) throw new Error(`demo: ${id}'s bundle failed on purpose (?failbundle=)`);
}

async function loadDefinition(url: string): Promise<PluginDefinition> {
  const m = (await import(/* @vite-ignore */ url)) as { default?: PluginDefinition };
  if (!m.default || typeof m.default.apply !== "function") throw new Error(`${url} has no plugin definition`);
  return m.default;
}

async function loadText(url: string): Promise<string> {
  const r = await fetch(url, { credentials: "same-origin" });
  if (!r.ok) throw new Error(`${url}: HTTP ${r.status}`);
  return r.text();
}

interface Ctl {
  /** Re-reads the list from the kernel (after a plugin is turned on or off). */
  reload: () => Promise<void>;
  devMode: boolean;
  /** The first list has been loaded (or failed): the slots hold what the enabled plugins contribute. */
  loaded: boolean;
  /** A load is running (the first one or a reload). */
  loading: boolean;
  /** Plugins whose browser part did not load, with the reason; `reload` tries them again. */
  failed: ReadonlyMap<string, string>;
  /** The plugin list itself did not load. */
  listError: string | null;
}

const CtlContext = createContext<Ctl>({ reload: async () => {}, devMode: false, loaded: true, loading: false, failed: new Map(), listError: null });

export const usePlugins = () => useContext(CtlContext);

const log = (msg: string, err?: unknown) => console.warn(`plugins: ${msg}`, err ?? "");

/** Wraps the signed-in shell: creates the host, keeps it in step with the kernel and the language. */
export function PluginsProvider({ children }: { children: ReactNode }) {
  const lang = useLang();
  const toast = useToast();
  const host = useMemo(() => {
    shareModules();
    return new PluginHost({
      lang,
      events: DEMO ? new EventStream({ factory: MockEventSource.factory }) : undefined,
      sandboxAssets: () => import("@sealpilot/plugin-client/sandbox-assets").then((m) => m.default()),
      log,
    });
    // One host for the session; the language is pushed below.
  }, []);
  // Torn down when the shell goes (sign-out). StrictMode's mount, unmount, mount must not destroy it.
  const mounted = useRef(0);
  useEffect(() => {
    mounted.current++;
    return () => {
      mounted.current--;
      setTimeout(() => {
        if (mounted.current === 0) host.destroy();
      }, 0);
    };
  }, [host]);
  useEffect(() => host.setEnv({ lang }), [host, lang]);
  // What the host draws around plugins (a frame starting, failed, a retry), in the page's language.
  useEffect(() => {
    const d = dicts[lang];
    host.ui.setStrings({ loading: d.ldPlugin, failed: d.ldPluginErrTitle, retry: d.ldRetry });
  }, [host, lang]);
  // Plugin toasts join the page's own stack (one place, one style), labelled with the plugin's name.
  useEffect(() => {
    const seen = new Set<number>();
    return host.ui.subscribe(() => {
      for (const t of host.ui.get().toasts) {
        if (seen.has(t.id)) continue;
        seen.add(t.id);
        toast({ text: t.text, kind: t.kind, from: t.pluginName });
      }
    });
  }, [host, toast]);
  const [devMode, setDevMode] = useState(false);
  const [loaded, setLoaded] = useState(false);
  const [loading, setLoading] = useState(true);
  const [failed, setFailed] = useState<ReadonlyMap<string, string>>(new Map());
  const [listError, setListError] = useState<string | null>(null);

  const reload = useCallback(async () => {
    let list: ClientPlugins;
    setLoading(true);
    try {
      list = await api<ClientPlugins>("GET", "/kernel/client-plugins");
    } catch (e) {
      log("cannot list plugins", e);
      setListError(e instanceof Error ? e.message : String(e));
      setLoaded(true);
      setLoading(false);
      return;
    }
    setListError(null);
    const broke = new Map<string, string>();
    setDevMode(list.dev_mode);
    const wanted = new Map(list.plugins.map((p) => [p.manifest.id, p]));
    for (const s of host.statuses()) if (!wanted.has(s.id)) host.unregister(s.id);
    await Promise.all(
      list.plugins.map(async (p) => {
        const id = p.manifest.id;
        if (host.status(id)) return;
        try {
          await demoBundle(id);
          if (p.manifest.sandbox || p.trust !== "official") {
            host.register({ manifest: { ...p.manifest, sandbox: true }, bundle: await loadText(p.bundle), inject: p.inject });
          } else {
            host.register({ manifest: p.manifest, definition: await loadDefinition(p.bundle) });
          }
          await host.enable(id);
        } catch (e) {
          log(`${id} not loaded`, e);
          broke.set(id, e instanceof Error ? e.message : String(e));
          // Registered but not started: let the next reload try it from the start.
          if (host.status(id)) host.unregister(id);
        }
      }),
    );
    await host.setServices(list.services);
    setFailed(broke);
    setLoaded(true);
    setLoading(false);
  }, [host]);
  useEffect(() => {
    void reload();
  }, [reload]);

  const ctl = useMemo(() => ({ reload, devMode, loaded, loading, failed, listError }), [reload, devMode, loaded, loading, failed, listError]);
  return (
    <CtlContext.Provider value={ctl}>
      <PluginHostProvider host={host} toasts={false}>
        {children}
      </PluginHostProvider>
    </CtlContext.Provider>
  );
}
