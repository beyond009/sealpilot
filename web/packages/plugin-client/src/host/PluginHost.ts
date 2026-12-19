import { readTokens, type Tokens } from "@sealpilot/ui";
import { createRuntime, type CtxBackend, type PluginRuntime } from "../ctx";
import { EffectScope } from "../effects";
import { EnvStore, type HostEnv } from "../env";
import { EventStream } from "../events";
import { pickName, translate } from "../i18n";
import { Grants, isOfficialId, type EventRef } from "../permissions";
import { RemoteClient } from "../remote";
import { normalizeDialog } from "../uiopts";
import type { ClientManifest, Dispose, KernelEvent, Lang, PluginDefinition, Theme } from "../types";
import { BridgeHost, type BridgeOptions, type FrameHooks, type FrameRecord } from "./bridge";
import { SlotRegistry } from "./slots";
import { buildSrcdoc, SANDBOX_FLAGS } from "./srcdoc";
import { HostUi, type HostUiOptions } from "./ui";

export interface SandboxAssets {
  /** The sandbox runtime (React, ReactDOM, @sealpilot/ui, the guest ctx) as one classic script. */
  runtime: string;
  /** tokens.css + ui.css + the Archivo face as data: URLs. */
  css: string;
}

export interface EventSubscriber {
  /** Events for `plugin` only: the kernel tags each event with the plugins whose grants cover it. */
  subscribe(ref: EventRef, handler: (ev: KernelEvent) => void, plugin?: string): Dispose;
}

export interface PluginHostOptions {
  lang?: Lang;
  /** Fixed theme; when left out the host follows prefers-color-scheme. */
  theme?: Theme;
  /** Token values pushed into frames; default: computed from document.documentElement. */
  tokens?: () => Tokens;
  /** fetch used for ctx.remote (tests and the dev harness pass a mock). */
  fetch?: typeof fetch;
  /** Kernel event source; default an EventStream on /api/kernel/events. */
  events?: EventSubscriber;
  /** Loads the sandbox runtime; needed only when a sandboxed plugin is registered. */
  sandboxAssets?: () => Promise<SandboxAssets>;
  /** Developer mode: let a non-official plugin run in the page. Never on in production. */
  allowInPageThirdParty?: boolean;
  /** Where hidden main frames live; default a hidden div at the end of <body>. */
  frameContainer?: HTMLElement;
  /** Time a sandboxed plugin gets to finish apply. */
  startTimeoutMs?: number;
  bridge?: BridgeOptions;
  ui?: HostUiOptions;
  log?: (msg: string, err?: unknown) => void;
}

export type PluginState = "disabled" | "waiting" | "starting" | "active" | "failed";

export interface PluginStatus {
  id: string;
  name: string;
  sandbox: boolean;
  state: PluginState;
  error?: string;
  /** Services from `inject` the host does not have yet. */
  missing: string[];
}

export interface PluginInput {
  manifest: ClientManifest;
  /** In-page plugins: the definePlugin object. */
  definition?: PluginDefinition;
  /** Sandboxed plugins: the plugin bundle (an ES module as text, see bundlePlugin). */
  bundle?: string;
  /** For sandboxed plugins (the definition lives in the bundle): `inject` from the manifest. */
  inject?: string[];
}

interface Rec {
  manifest: ClientManifest;
  grants: Grants;
  def?: PluginDefinition;
  bundle?: string;
  sandbox: boolean;
  inject: string[];
  wanted: boolean;
  state: PluginState;
  error?: string;
  scope?: EffectScope;
  runtime?: PluginRuntime;
  failures: number[];
  run: number;
}

const FAILURE_WINDOW_MS = 10 * 60 * 1000;
const FAILURE_LIMIT = 3;

/**
 * Runs plugins' browser parts. Official plugins run in the page; the rest run in sandboxed
 * frames, one hidden "main" frame per plugin (apply, events, effects) plus one frame per slot
 * contribution on screen. Both kinds get the same ctx from createRuntime.
 */
export class PluginHost {
  readonly slots = new SlotRegistry();
  readonly ui: HostUi;
  readonly env: EnvStore;
  readonly bridge: BridgeHost;
  readonly events: EventSubscriber;
  private readonly remote: RemoteClient;
  private readonly plugins = new Map<string, Rec>();
  private services: Set<string> | null = null;
  private listeners = new Set<() => void>();
  private statusCache: PluginStatus[] | null = null;
  private assetsPromise: Promise<SandboxAssets> | null = null;
  private hiddenContainer: HTMLElement | null = null;
  private teardown = new EffectScope();
  private readonly srcdoc = buildSrcdoc();

  constructor(private readonly opts: PluginHostOptions = {}) {
    this.ui = new HostUi(opts.ui);
    this.env = new EnvStore({ lang: opts.lang ?? "en", theme: opts.theme ?? systemTheme() });
    this.events = opts.events ?? new EventStream();
    this.remote = new RemoteClient({ fetch: opts.fetch });
    this.bridge = new BridgeHost(
      {
        plugin: (id) => {
          const r = this.plugins.get(id);
          if (!r || !r.sandbox || !r.bundle || !r.scope || r.scope.disposed) return undefined;
          return { grants: r.grants, name: this.nameOf(r), bundle: r.bundle };
        },
        assets: () => this.assets(),
        env: () => this.fullEnv(),
        remote: (g, m, a) => this.remote.call(g, m, a),
        subscribe: (ref, h, plugin) => this.events.subscribe(ref, h, plugin),
        ui: this.ui,
        registerSlot: (pluginId, spec) => this.slots.add({ pluginId, ...spec, sandbox: true }),
        invalidate: (pluginId, key, from) => {
          for (const f of this.bridge.framesOf(pluginId)) if (f !== from) this.bridge.push(f, { v: 1, push: "invalidate", key });
        },
      },
      opts.bridge,
    );
    if (typeof window !== "undefined") {
      this.teardown.add(this.bridge.listen(window));
      if (!opts.theme && window.matchMedia) {
        const mq = window.matchMedia("(prefers-color-scheme: dark)");
        const h = () => this.setEnv({ theme: mq.matches ? "dark" : "light" });
        mq.addEventListener("change", h);
        this.teardown.add(() => mq.removeEventListener("change", h));
      }
    }
  }

  // ---------- registry ----------

  register(input: PluginInput): void {
    const { manifest } = input;
    const grants = new Grants(manifest);
    if (this.plugins.has(grants.id)) throw new Error(`plugin ${grants.id} is already registered`);
    const sandbox = input.bundle != null;
    if (sandbox && input.definition) throw new Error("give either a definition (in-page) or a bundle (sandbox), not both");
    if (!sandbox) {
      if (!input.definition) throw new Error(`plugin ${grants.id} needs a definition or a bundle`);
      if (manifest.sandbox) throw new Error(`plugin ${grants.id} is flagged sandbox: give its bundle`);
      if (!isOfficialId(grants.id) && !this.opts.allowInPageThirdParty)
        throw new Error(`plugin ${grants.id} is not official; it must run sandboxed`);
      if (input.definition.id !== grants.id) throw new Error(`definition id ${input.definition.id} does not match manifest id ${grants.id}`);
    } else if (typeof input.bundle !== "string" || !input.bundle) {
      throw new Error("bundle must be the plugin module's source text");
    }
    this.plugins.set(grants.id, {
      manifest,
      grants,
      def: input.definition,
      bundle: input.bundle,
      sandbox,
      inject: input.definition?.inject ?? input.inject ?? [],
      wanted: false,
      state: "disabled",
      failures: [],
      run: 0,
    });
    this.changed();
  }

  unregister(id: string) {
    this.disable(id);
    this.plugins.delete(id);
    this.changed();
  }

  async enable(id: string): Promise<void> {
    const r = this.need(id);
    r.wanted = true;
    if (r.state === "failed") {
      r.failures = [];
      r.error = undefined;
    }
    await this.reconcile(r);
  }

  disable(id: string): void {
    const r = this.plugins.get(id);
    if (!r) return;
    r.wanted = false;
    this.stop(r, "disabled");
  }

  /** Kernel services available to plugins' `inject`. null (the default) means "do not gate". */
  async setServices(names: Iterable<string> | null) {
    this.services = names ? new Set(names) : null;
    await Promise.all([...this.plugins.values()].map((r) => this.reconcile(r)));
  }

  setEnv(next: Partial<Pick<HostEnv, "lang" | "theme">>) {
    this.env.set(next);
    this.bridge.broadcastEnv(this.fullEnv());
  }

  // ---------- status ----------

  statuses = (): PluginStatus[] => {
    if (!this.statusCache)
      this.statusCache = [...this.plugins.values()].map((r) => ({
        id: r.grants.id,
        name: this.nameOf(r),
        sandbox: r.sandbox,
        state: r.state,
        error: r.error,
        missing: this.missing(r),
      }));
    return this.statusCache;
  };

  status(id: string): PluginStatus | undefined {
    return this.statuses().find((s) => s.id === id);
  }

  subscribe = (l: () => void): Dispose => {
    this.listeners.add(l);
    return () => this.listeners.delete(l);
  };

  displayName(id: string): string {
    const r = this.plugins.get(id);
    return r ? this.nameOf(r) : id;
  }

  /**
   * The label of a contribution shown as a menu item or tab: the plugin's own string `slot.<slot>.<key>` in the
   * current language (in-page plugins, from their i18n bundles), else the plugin's display name.
   */
  slotLabel(c: { pluginId: string; name: string; key: string }): string {
    const r = this.plugins.get(c.pluginId);
    if (!r) return c.pluginId;
    const k = `slot.${c.name}.${c.key}`;
    const s = r.def && !r.sandbox ? translate(r.def.i18n, this.env.get().lang, k) : k;
    return s === k ? this.nameOf(r) : s;
  }

  /** A contribution crashed. Three failures in ten minutes disable the plugin. */
  reportFailure(id: string, err: unknown) {
    const r = this.plugins.get(id);
    if (!r) return;
    this.log(`plugin ${id} failed`, err);
    const now = Date.now();
    r.failures = [...r.failures.filter((t) => now - t < FAILURE_WINDOW_MS), now];
    if (r.failures.length >= FAILURE_LIMIT) {
      r.wanted = false;
      this.stop(r, "failed", `failed ${FAILURE_LIMIT} times in 10 minutes: ${errText(err)}`);
    }
  }

  // ---------- sandbox frames (used by <SandboxFrame/>) ----------

  get frameSrcdoc(): string {
    return this.srcdoc;
  }

  attachRenderFrame(iframe: HTMLIFrameElement, init: { pluginId: string; target: { name: string; key: string }; hooks: FrameHooks }): FrameRecord {
    const win = iframe.contentWindow;
    if (!win) throw new Error("the frame is not in the document");
    return this.bridge.addFrame(win, { pluginId: init.pluginId, role: "render", target: init.target, hooks: init.hooks });
  }

  detachFrame(rec: FrameRecord) {
    this.bridge.removeFrame(rec);
  }

  /** Disables everything and stops listening. */
  destroy() {
    for (const r of this.plugins.values()) this.disable(r.grants.id);
    this.teardown.dispose();
    this.hiddenContainer?.remove();
  }

  // ---------- internals ----------

  private async reconcile(r: Rec) {
    if (!r.wanted) return;
    const ok = this.missing(r).length === 0;
    if (!ok) {
      if (r.state === "active" || r.state === "starting") this.stop(r, "waiting");
      else if (r.state !== "waiting") {
        r.state = "waiting";
        this.changed();
      }
      return;
    }
    if (r.state === "active" || r.state === "starting") return;
    await this.start(r);
  }

  private async start(r: Rec) {
    const run = ++r.run;
    const scope = new EffectScope((err) => this.log(`plugin ${r.grants.id}: undo failed`, err));
    r.scope = scope;
    r.state = "starting";
    r.error = undefined;
    this.changed();
    try {
      if (r.sandbox) await this.startSandboxed(r, scope);
      else await this.startInPage(r, scope);
      if (run !== r.run) return;
      r.state = "active";
      this.changed();
    } catch (err) {
      if (run !== r.run) return;
      this.log(`plugin ${r.grants.id} did not start`, err);
      r.wanted = false;
      this.stop(r, "failed", errText(err));
    }
  }

  private stop(r: Rec, state: PluginState, error?: string) {
    r.run++;
    const scope = r.scope;
    r.scope = undefined;
    r.runtime = undefined;
    scope?.dispose();
    this.ui.dismissPlugin(r.grants.id);
    r.state = state;
    r.error = error;
    this.changed();
  }

  private async startInPage(r: Rec, scope: EffectScope) {
    const def = r.def!;
    const id = r.grants.id;
    const live = () => !scope.disposed;
    let runtime: PluginRuntime | undefined;
    const backend: CtxBackend = {
      registerSlot: (spec, component) => this.slots.add({ pluginId: id, ...spec, component, runtime }),
      call: (method, args) => this.remote.call(r.grants, method, args),
      subscribe: (ref, h) => this.events.subscribe(ref, h, id),
      toast: (t) => live() && this.ui.toast(id, this.nameOf(r), t),
      dialog: (d) => (live() ? this.ui.dialog(id, this.nameOf(r), normalizeDialog(d)) : Promise.resolve(null)),
      open: (url) => (live() ? this.ui.open(id, this.nameOf(r), new URL(url)) : Promise.resolve(false)),
    };
    runtime = createRuntime({ def, manifest: r.manifest, backend, env: this.env, scope });
    r.runtime = runtime;
    await def.apply(runtime.ctx);
    runtime.endApply();
  }

  private async startSandboxed(r: Rec, scope: EffectScope) {
    await this.assets();
    const id = r.grants.id;
    const iframe = this.makeFrame(`${this.nameOf(r)} (background)`);
    iframe.setAttribute("aria-hidden", "true");
    iframe.style.display = "none";
    this.container().appendChild(iframe);
    scope.add(() => iframe.remove());
    let started = false;
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("the plugin did not start in time")), this.opts.startTimeoutMs ?? 15_000);
      const failed = (msg: string) => {
        clearTimeout(timer);
        if (!started) reject(new Error(msg));
        else this.reportFailure(id, new Error(msg));
      };
      let loads = 0;
      iframe.addEventListener("load", () => {
        if (++loads > 1) {
          // The srcdoc loads once. A second load means the plugin navigated its frame.
          failed("the plugin's frame navigated away");
          if (started) {
            r.wanted = false;
            this.stop(r, "failed", "the plugin's frame navigated away");
          }
        }
      });
      const frame = this.bridge.addFrame(iframe.contentWindow!, {
        pluginId: id,
        role: "main",
        hooks: {
          onReady: () => {
            clearTimeout(timer);
            started = true;
            resolve();
          },
          onError: (msg) => failed(msg),
        },
      });
      scope.add(() => this.bridge.removeFrame(frame));
    });
  }

  makeFrame(title: string): HTMLIFrameElement {
    const f = document.createElement("iframe");
    f.setAttribute("sandbox", SANDBOX_FLAGS);
    f.setAttribute("referrerpolicy", "no-referrer");
    f.setAttribute("title", title);
    f.srcdoc = this.srcdoc;
    return f;
  }

  private container(): HTMLElement {
    if (this.opts.frameContainer) return this.opts.frameContainer;
    if (!this.hiddenContainer) {
      const d = document.createElement("div");
      d.dataset.sealpilotPluginFrames = "";
      d.hidden = true;
      document.body.appendChild(d);
      this.hiddenContainer = d;
    }
    return this.hiddenContainer;
  }

  private assets(): Promise<SandboxAssets> {
    if (!this.opts.sandboxAssets) return Promise.reject(new Error("no sandboxAssets given to PluginHost"));
    if (!this.assetsPromise) {
      this.assetsPromise = this.opts.sandboxAssets();
      this.assetsPromise.catch(() => (this.assetsPromise = null));
    }
    return this.assetsPromise;
  }

  private fullEnv(): HostEnv {
    let tokens: Tokens | undefined;
    try {
      tokens = this.opts.tokens ? this.opts.tokens() : typeof document !== "undefined" ? readTokens(document.documentElement) : undefined;
    } catch {
      tokens = undefined;
    }
    return { ...this.env.get(), tokens };
  }

  private missing(r: Rec): string[] {
    if (!this.services) return [];
    return r.inject.filter((s) => !this.services!.has(s));
  }

  private nameOf(r: Rec): string {
    return pickName(r.manifest.name, this.env.get().lang, r.grants.id);
  }

  private need(id: string): Rec {
    const r = this.plugins.get(id);
    if (!r) throw new Error(`unknown plugin ${id}`);
    return r;
  }

  private changed() {
    this.statusCache = null;
    for (const l of [...this.listeners]) l();
  }

  private log(msg: string, err?: unknown) {
    (this.opts.log ?? ((m: string, e?: unknown) => console.warn(`[plugins] ${m}`, e ?? "")))(msg, err);
  }
}

function systemTheme(): Theme {
  return typeof window !== "undefined" && window.matchMedia?.("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));
