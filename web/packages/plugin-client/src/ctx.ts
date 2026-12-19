import type { ComponentType } from "react";
import { EffectScope } from "./effects";
import { EnvStore } from "./env";
import { translate } from "./i18n";
import { Grants, type EventRef } from "./permissions";
import { RemoteCache } from "./remote";
import { normalizeDialog, normalizeOpenUrl, normalizeToast } from "./uiopts";
import type { ClientManifest, DialogOptions, Dispose, KernelEvent, PluginCtx, PluginDefinition, SlotSpec, ToastOptions } from "./types";

/**
 * What a ctx needs from its host. The in-page host implements it directly; the sandbox runtime
 * implements it over the postMessage bridge. Both get the same ctx from createRuntime, which is
 * what keeps the two hosts on one contract.
 */
export interface CtxBackend {
  registerSlot(spec: Required<SlotSpec>, component: ComponentType<any>): Dispose;
  call(method: string, args: unknown): Promise<unknown>;
  subscribe(ref: EventRef, handler: (ev: KernelEvent) => void): Dispose;
  toast(opts: ToastOptions): void;
  dialog(opts: DialogOptions): Promise<string | null>;
  open(url: string): Promise<boolean>;
  /** Tells the plugin's other views (sandbox frames) to invalidate too. */
  broadcastInvalidate?(key: string): void;
}

export interface PluginRuntime {
  ctx: PluginCtx;
  def: PluginDefinition;
  grants: Grants;
  env: EnvStore;
  cache: RemoteCache;
  scope: EffectScope;
  /** Ends the apply phase. In a render frame apply-time side effects are inert until then. */
  endApply(): void;
}

export interface RuntimeOptions {
  def: PluginDefinition;
  manifest: ClientManifest;
  backend: CtxBackend;
  env: EnvStore;
  scope: EffectScope;
  /**
   * Sandbox render frames run apply only to collect slot components. Apply-time on/effect/ui
   * calls are then inert: they run once, in the plugin's main frame.
   */
  inertApply?: boolean;
}

const noop = () => {};

export function createRuntime(o: RuntimeOptions): PluginRuntime {
  const { def, backend, env, scope } = o;
  const grants = new Grants(o.manifest);
  if (def.id !== grants.id) throw new Error(`plugin id ${def.id} does not match its manifest (${grants.id})`);
  let inert = !!o.inertApply;

  const call = (method: string, args: unknown): Promise<unknown> => {
    try {
      grants.remote(method);
    } catch (err) {
      return Promise.reject(err);
    }
    return backend.call(method, args);
  };
  const cache = new RemoteCache(call);

  const ctx: PluginCtx = {
    id: def.id,
    get lang() {
      return env.get().lang;
    },
    get theme() {
      return env.get().theme;
    },
    t: (key, vars) => translate(def.i18n, env.get().lang, key, vars),
    slots: {
      register(spec, component) {
        if (!spec || typeof spec !== "object") throw new TypeError("slots.register needs {name, key}");
        grants.slot(spec.name, spec.key);
        const order = spec.order ?? 100;
        if (typeof order !== "number" || !Number.isFinite(order)) throw new TypeError("slot order must be a finite number");
        if (typeof component !== "function" && (typeof component !== "object" || component === null))
          throw new TypeError("slots.register needs a component");
        return scope.add(backend.registerSlot({ name: spec.name, key: spec.key, order }, component as ComponentType<any>));
      },
    },
    remote: {
      call: <T,>(method: string, args?: unknown) => call(method, args) as Promise<T>,
    },
    on(event, handler) {
      const ref = grants.event(event);
      if (inert) return noop;
      const wrapped = (ev: KernelEvent) => handler(ev.payload as never, ev as never);
      return scope.add(backend.subscribe(ref, wrapped));
    },
    ui: {
      toast(opts) {
        const t = normalizeToast(opts);
        if (!inert) backend.toast(t);
      },
      dialog(opts) {
        let d: DialogOptions;
        try {
          d = normalizeDialog(opts);
        } catch (err) {
          return Promise.reject(err);
        }
        return inert ? Promise.resolve(null) : backend.dialog(d);
      },
      open(url) {
        let u: URL;
        try {
          u = normalizeOpenUrl(url);
        } catch (err) {
          return Promise.reject(err);
        }
        return inert ? Promise.resolve(false) : backend.open(u.href);
      },
    },
    effect(start, stop) {
      if (inert) return noop;
      return scope.effect(start, stop);
    },
    invalidate(key) {
      if (typeof key !== "string" || !key) return;
      cache.invalidate(key);
      backend.broadcastInvalidate?.(key);
    },
  };

  return {
    ctx,
    def,
    grants,
    env,
    cache,
    scope,
    endApply: () => {
      inert = false;
    },
  };
}
