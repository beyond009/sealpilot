// The sandbox runtime. Bundled (with React, ReactDOM and @sealpilot/ui) into one classic script
// by the Vite plugin, sent to each frame as text by the host, and started by the bootstrap.
import * as React from "react";
import * as ReactDOM from "react-dom";
import * as ReactDOMClient from "react-dom/client";
import * as JsxRuntime from "react/jsx-runtime";
import * as UI from "@sealpilot/ui";
import { applyTokens, TOKEN_NAMES } from "@sealpilot/ui";
import * as Client from "../index";
import { createRuntime } from "../ctx";
import { EffectScope } from "../effects";
import { EnvStore, isLang, isTheme, type HostEnv } from "../env";
import type { HelloValue } from "../protocol";
import { ContributionBoundary, PluginRuntimeContext } from "../react";
import type { ComponentType } from "react";
import type { PluginDefinition } from "../types";
import { guestBackend } from "./backend";
import { GuestBridge } from "./guestBridge";

declare global {
  interface Window {
    __sealpilotInit?: HelloValue;
    __sealpilot?: { modules: Record<string, unknown> };
  }
}

/** Modules a plugin bundle imports from the host instead of bundling its own copy. */
const SHARED_MODULES: Record<string, unknown> = {
  react: React,
  "react/jsx-runtime": JsxRuntime,
  "react/jsx-dev-runtime": JsxRuntime,
  "react-dom": ReactDOM,
  "react-dom/client": ReactDOMClient,
  "@sealpilot/ui": UI,
  "@sealpilot/plugin-client": Client,
};

function applyEnv(env: HostEnv) {
  const root = document.documentElement;
  root.dataset.theme = env.theme;
  root.lang = env.lang === "zh" ? "zh-CN" : "en";
  for (const n of TOKEN_NAMES) root.style.removeProperty(n);
  if (env.tokens) applyTokens(root, env.tokens);
}

async function main() {
  const init = window.__sealpilotInit;
  delete window.__sealpilotInit;
  if (!init) return;
  const bridge = new GuestBridge(window.parent, window);
  const report = (phase: string, err: unknown) =>
    bridge.request("frame.error", { phase, message: err instanceof Error ? `${err.name}: ${err.message}` : String(err) }).catch(() => {});

  try {
    window.__sealpilot = { modules: SHARED_MODULES };
    const env = new EnvStore({
      lang: isLang(init.env?.lang) ? init.env.lang : "en",
      theme: isTheme(init.env?.theme) ? init.env.theme : "light",
      tokens: init.env?.tokens,
    });
    applyEnv(env.get());

    const url = URL.createObjectURL(new Blob([init.bundle], { type: "text/javascript" }));
    const mod = (await import(/* @vite-ignore */ url)) as { default?: PluginDefinition };
    URL.revokeObjectURL(url);
    const def = mod.default;
    if (!def || typeof def.apply !== "function") throw new Error("the plugin bundle has no default definePlugin export");

    const render = init.role === "render";
    const { backend, local, onPush } = guestBackend(bridge, render ? "render" : "main");

    const scope = new EffectScope();
    const rt = createRuntime({ def, manifest: init.manifest, backend, env, scope, inertApply: render });

    let props: Record<string, unknown> = init.props ?? {};
    const propsListeners = new Set<() => void>();
    bridge.onPush((p) => {
      if (p.push === "env") {
        const next = p.env;
        env.set({ lang: isLang(next.lang) ? next.lang : env.get().lang, theme: isTheme(next.theme) ? next.theme : env.get().theme, tokens: next.tokens });
        applyEnv(env.get());
      } else if (p.push === "props") {
        props = p.props;
        for (const l of [...propsListeners]) l();
      } else if (p.push === "event") {
        onPush(p);
      } else if (p.push === "invalidate") {
        rt.cache.invalidate(p.key);
      }
    });

    try {
      await def.apply(rt.ctx);
    } catch (err) {
      await report("apply", err);
      return;
    }
    rt.endApply();

    if (!render) {
      await bridge.request("frame.ready");
      return;
    }

    const target = init.target!;
    const Found = local.get(`${target.name}/${target.key}`);
    if (!Found) throw new Error(`the plugin did not register ${target.name}/${target.key} in this frame`);

    const Comp: ComponentType<any> = Found;
    const rootEl = document.getElementById("root")!;
    const ro = new ResizeObserver(() => {
      const h = rootEl.getBoundingClientRect().height;
      bridge.request("frame.resize", { height: h }).catch(() => {});
    });
    ro.observe(rootEl);

    function View() {
      const p = React.useSyncExternalStore(
        (l) => {
          propsListeners.add(l);
          return () => propsListeners.delete(l);
        },
        () => props,
      );
      React.useEffect(() => {
        bridge.request("frame.ready").catch(() => {});
      }, []);
      return (
        <ContributionBoundary name={init!.name} onError={(err) => void report("render", err)}>
          <PluginRuntimeContext.Provider value={rt}>
            <Comp {...p} />
          </PluginRuntimeContext.Provider>
        </ContributionBoundary>
      );
    }
    ReactDOMClient.createRoot(rootEl).render(<View />);
  } catch (err) {
    await report("boot", err);
  }
}

void main();
