import { EffectScope } from "../effects";
import type { HostEnv } from "../env";
import { Grants, isValidSlotKey, type EventRef } from "../permissions";
import { PermissionError, type Dispose, type KernelEvent } from "../types";
import { isOp, parseRequest, type BridgeError, type BridgePush, type BridgeReply, type BridgeRequest, type FrameRole, type HelloValue } from "../protocol";
import { RemoteError } from "../remote";
import { normalizeDialog, normalizeOpenUrl, normalizeToast } from "../uiopts";

import type { HostUi } from "./ui";

/** Something that can receive postMessage (an iframe's contentWindow, or a fake in tests). */
export interface MessageTarget {
  postMessage(message: unknown, targetOrigin: string): void;
}

export interface FrameHooks {
  onReady?(): void;
  onResize?(height: number): void;
  /** The frame reported a failure (boot, apply or render) or was killed for abuse. */
  onError?(message: string, phase: string): void;
  getProps?(): Record<string, unknown>;
}

export interface FrameRecord {
  readonly frameId: number;
  readonly pluginId: string;
  readonly role: FrameRole;
  readonly target?: { name: string; key: string };
  readonly window: MessageTarget;
  readonly hooks: FrameHooks;
  /** Event subscriptions and slot registrations made by this frame; undone when it goes. */
  readonly scope: EffectScope;
  hello: boolean;
  ready: boolean;
  closed: boolean;
  tokens: number;
  lastRefill: number;
  rejected: number;
  subs: Map<number, Dispose>;
  slotRegs: Map<string, Dispose>;
}

/** What the bridge needs to know about a sandboxed plugin. */
export interface SandboxPluginInfo {
  grants: Grants;
  name: string;
  bundle: string;
}

export interface BridgeDeps {
  plugin(id: string): SandboxPluginInfo | undefined;
  assets(): Promise<{ runtime: string; css: string }>;
  env(): HostEnv;
  remote(grants: Grants, method: string, args: unknown): Promise<unknown>;
  /** Subscribes on behalf of `plugin`: only events the kernel addressed to it are delivered. */
  subscribe(ref: EventRef, handler: (ev: KernelEvent) => void, plugin: string): Dispose;
  ui: HostUi;
  registerSlot(pluginId: string, spec: { name: string; key: string; order: number }): Dispose;
  /** ctx.invalidate in one frame: the host tells the plugin's other frames. */
  invalidate(pluginId: string, key: string, from: FrameRecord): void;
}

export interface BridgeOptions {
  /** Token bucket per frame. */
  burst?: number;
  perSecond?: number;
  /** A frame that keeps flooding after this many rate-limited requests is killed. */
  killAfterRejected?: number;
  maxMessageBytes?: number;
  maxSubscriptions?: number;
  now?: () => number;
  /** Raw message log for debugging and tests. */
  onDrop?(reason: "unknown_source" | "malformed" | "too_large", data: unknown): void;
}

/**
 * The host side of the sandbox bridge. One instance serves every frame on the page:
 *  - a message is only considered if event.source is a frame this bridge created;
 *  - anything that is not {v:1, id, op, args?} is dropped without a reply;
 *  - each frame has a token bucket; floods get "rate_limited" and, if they persist, the frame is killed;
 *  - every op is checked against that plugin's grants (manifest ui slots, events.listen, client.remote).
 */
export class BridgeHost {
  private frames = new Map<unknown, FrameRecord>();
  private seq = 0;
  private readonly burst: number;
  private readonly perSecond: number;
  private readonly killAfter: number;
  private readonly maxBytes: number;
  private readonly maxSubs: number;
  private readonly now: () => number;
  readonly stats = { dropped: 0, denied: 0, rateLimited: 0, handled: 0 };

  constructor(
    private readonly deps: BridgeDeps,
    private readonly opts: BridgeOptions = {},
  ) {
    this.burst = opts.burst ?? 60;
    this.perSecond = opts.perSecond ?? 30;
    this.killAfter = opts.killAfterRejected ?? 300;
    this.maxBytes = opts.maxMessageBytes ?? 1 << 20;
    this.maxSubs = opts.maxSubscriptions ?? 64;
    this.now = opts.now ?? (() => Date.now());
  }

  /** Listens on the host window. Returns the undo. */
  listen(win: Window): Dispose {
    const h = (e: MessageEvent) => void this.handleMessage(e);
    win.addEventListener("message", h);
    return () => win.removeEventListener("message", h);
  }

  addFrame(win: MessageTarget, init: { pluginId: string; role: FrameRole; target?: { name: string; key: string }; hooks?: FrameHooks }): FrameRecord {
    if (this.frames.has(win)) throw new Error("frame already registered");
    const rec: FrameRecord = {
      frameId: ++this.seq,
      pluginId: init.pluginId,
      role: init.role,
      target: init.target,
      window: win,
      hooks: init.hooks ?? {},
      scope: new EffectScope(),
      hello: false,
      ready: false,
      closed: false,
      tokens: this.burst,
      lastRefill: this.now(),
      rejected: 0,
      subs: new Map(),
      slotRegs: new Map(),
    };
    this.frames.set(win, rec);
    return rec;
  }

  removeFrame(rec: FrameRecord) {
    if (rec.closed) return;
    rec.closed = true;
    if (this.frames.get(rec.window) === rec) this.frames.delete(rec.window);
    rec.scope.dispose();
  }

  framesOf(pluginId: string): FrameRecord[] {
    return [...this.frames.values()].filter((f) => f.pluginId === pluginId);
  }

  push(rec: FrameRecord, msg: BridgePush) {
    if (rec.closed || !rec.hello) return;
    try {
      rec.window.postMessage(msg, "*");
    } catch {
      /* the frame is gone */
    }
  }

  broadcastEnv(env: HostEnv) {
    for (const f of this.frames.values()) this.push(f, { v: 1, push: "env", env });
  }

  async handleMessage(ev: { source: unknown; data: unknown }): Promise<void> {
    const rec = ev.source != null ? this.frames.get(ev.source) : undefined;
    if (!rec || rec.closed) return this.drop("unknown_source", ev.data);
    if (!this.sizeOk(ev.data)) return this.drop("too_large", ev.data);
    const req = parseRequest(ev.data);
    if (!req) return this.drop("malformed", ev.data);
    if (!this.take(rec)) {
      this.stats.rateLimited++;
      rec.rejected++;
      if (rec.rejected >= this.killAfter) {
        this.kill(rec, "flooded the bridge");
        return;
      }
      return this.reply(rec, req, { code: "rate_limited", message: "too many requests" });
    }
    let value: unknown;
    try {
      value = await this.dispatch(rec, req);
    } catch (err) {
      return this.reply(rec, req, toBridgeError(err, this.stats));
    }
    this.stats.handled++;
    this.reply(rec, req, undefined, value);
  }

  private async dispatch(rec: FrameRecord, req: BridgeRequest): Promise<unknown> {
    const { op, args } = req;
    if (!isOp(op)) throw new BridgeFailure("unknown_op", `unknown op ${op}`);
    if (op !== "frame.hello" && !rec.hello) throw new BridgeFailure("not_ready", "say frame.hello first");
    const info = this.deps.plugin(rec.pluginId);
    if (!info) throw new BridgeFailure("denied", "plugin is not active");
    const g = info.grants;

    switch (op) {
      case "frame.hello": {
        if (rec.hello || req.id !== 0) throw new BridgeFailure("denied", "hello already done");
        const assets = await this.deps.assets();
        rec.hello = true;
        const hello: HelloValue = {
          runtime: assets.runtime,
          css: assets.css,
          bundle: info.bundle,
          manifest: g.manifest,
          name: info.name,
          role: rec.role,
          target: rec.target,
          props: rec.hooks.getProps?.() ?? {},
          env: this.deps.env(),
        };
        return hello;
      }
      case "frame.ready":
        if (!rec.ready) {
          rec.ready = true;
          rec.hooks.onReady?.();
        }
        return null;
      case "frame.error":
        rec.hooks.onError?.(String(args.message ?? "failed").slice(0, 500), String(args.phase ?? "render").slice(0, 20));
        return null;
      case "frame.resize": {
        const h = args.height;
        if (typeof h !== "number" || !Number.isFinite(h)) throw new BridgeFailure("bad_args", "height must be a number");
        rec.hooks.onResize?.(Math.max(0, Math.min(10_000, Math.ceil(h))));
        return null;
      }
      case "slots.register": {
        if (rec.role !== "main") throw new BridgeFailure("denied", "only the plugin's main frame registers slots");
        const { name, key } = args;
        const order = args.order ?? 100;
        g.slot(name, key);
        if (!isValidSlotKey(key)) throw new BridgeFailure("bad_args", "invalid key");
        if (typeof order !== "number" || !Number.isFinite(order)) throw new BridgeFailure("bad_args", "order must be a finite number");
        const id = `${name as string}/${key}`;
        if (rec.slotRegs.has(id)) throw new BridgeFailure("bad_args", `${id} is already registered`);
        const undo = rec.scope.add(this.deps.registerSlot(rec.pluginId, { name: name as string, key, order }));
        rec.slotRegs.set(id, () => {
          rec.slotRegs.delete(id);
          undo();
        });
        return null;
      }
      case "slots.unregister": {
        const undo = rec.slotRegs.get(`${String(args.name)}/${String(args.key)}`);
        undo?.();
        return null;
      }
      case "remote.call": {
        g.remote(args.method);
        return await this.deps.remote(g, args.method as string, args.args);
      }
      case "events.subscribe": {
        const ref = g.event(args.event);
        if (rec.subs.size >= this.maxSubs) throw new BridgeFailure("denied", "too many subscriptions");
        const sub = ++this.seq;
        const undo = rec.scope.add(this.deps.subscribe(ref, (event) => this.push(rec, { v: 1, push: "event", sub, event }), rec.pluginId));
        rec.subs.set(sub, () => {
          rec.subs.delete(sub);
          undo();
        });
        return sub;
      }
      case "events.unsubscribe": {
        rec.subs.get(args.sub as number)?.();
        return null;
      }
      case "ui.toast":
        this.deps.ui.toast(rec.pluginId, info.name, normalizeToast(args));
        return null;
      case "ui.dialog":
        return await this.deps.ui.dialog(rec.pluginId, info.name, normalizeDialog(args));
      case "ui.open":
        return await this.deps.ui.open(rec.pluginId, info.name, normalizeOpenUrl(args.url));
      case "invalidate": {
        if (typeof args.key !== "string" || !args.key || args.key.length > 200) throw new BridgeFailure("bad_args", "key must be a short string");
        this.deps.invalidate(rec.pluginId, args.key, rec);
        return null;
      }
    }
  }

  private kill(rec: FrameRecord, why: string) {
    rec.hooks.onError?.(why, "bridge");
    this.removeFrame(rec);
  }

  private take(rec: FrameRecord): boolean {
    const t = this.now();
    rec.tokens = Math.min(this.burst, rec.tokens + ((t - rec.lastRefill) / 1000) * this.perSecond);
    rec.lastRefill = t;
    if (rec.tokens < 1) return false;
    rec.tokens -= 1;
    return true;
  }

  private sizeOk(data: unknown): boolean {
    if (typeof data === "string") return data.length <= this.maxBytes;
    try {
      const s = JSON.stringify(data);
      return s === undefined || s.length <= this.maxBytes;
    } catch {
      return false;
    }
  }

  private drop(reason: "unknown_source" | "malformed" | "too_large", data: unknown) {
    this.stats.dropped++;
    this.opts.onDrop?.(reason, data);
  }

  private reply(rec: FrameRecord, req: BridgeRequest, error?: BridgeError, value?: unknown) {
    if (rec.closed) return;
    const msg: BridgeReply = error ? { v: 1, id: req.id, ok: false, error } : { v: 1, id: req.id, ok: true, value };
    try {
      rec.window.postMessage(msg, "*");
    } catch {
      /* the frame is gone */
    }
  }
}

export class BridgeFailure extends Error {
  constructor(
    readonly code: BridgeError["code"],
    message: string,
  ) {
    super(message);
  }
}

function toBridgeError(err: unknown, stats: BridgeHost["stats"]): BridgeError {
  if (err instanceof BridgeFailure) {
    if (err.code === "denied") stats.denied++;
    return { code: err.code, message: err.message };
  }
  if (err instanceof PermissionError) {
    stats.denied++;
    return { code: "denied", message: err.message };
  }
  if (err instanceof RemoteError) return { code: "remote", message: err.message };
  if (err instanceof TypeError) return { code: "bad_args", message: err.message };
  return { code: "failed", message: err instanceof Error ? err.message : String(err) };
}
