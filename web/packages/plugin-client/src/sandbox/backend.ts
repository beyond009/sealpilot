import type { ComponentType } from "react";
import type { CtxBackend } from "../ctx";
import type { BridgePush } from "../protocol";
import type { KernelEvent } from "../types";
import type { GuestBridge } from "./guestBridge";

export interface GuestBackend {
  backend: CtxBackend;
  /** Slot components registered in this frame, by "name/key". */
  local: Map<string, ComponentType<any>>;
  /** Feeds host pushes for events to the matching handlers. */
  onPush(p: BridgePush): void;
}

/**
 * The ctx backend inside a sandbox frame: every call goes over the bridge, where the host checks it
 * again. The main frame registers slots with the host; a render frame keeps them local.
 */
export function guestBackend(bridge: GuestBridge, role: "main" | "render"): GuestBackend {
  const render = role === "render";
  const local = new Map<string, ComponentType<any>>();
  const subs = new Map<number, (ev: KernelEvent) => void>();

  const backend: CtxBackend = {
    registerSlot(spec, component) {
      const k = `${spec.name}/${spec.key}`;
      if (local.has(k)) throw new Error(`slot ${spec.name} already has key ${spec.key}`);
      local.set(k, component);
      if (!render) bridge.request("slots.register", { ...spec }).catch((e) => console.error(`[plugin] slots.register ${k}:`, e));
      return () => {
        local.delete(k);
        if (!render) bridge.request("slots.unregister", { name: spec.name, key: spec.key }).catch(() => {});
      };
    },
    call: (method, args) => bridge.request("remote.call", { method, args: args as never }),
    subscribe(ref, handler) {
      let sub: number | null = null;
      let gone = false;
      const event = ref.version != null ? `${ref.name}@${ref.version}` : ref.name;
      bridge.request<number>("events.subscribe", { event }).then(
        (id) => {
          if (gone) bridge.request("events.unsubscribe", { sub: id }).catch(() => {});
          else subs.set((sub = id), handler);
        },
        (e) => console.error(`[plugin] on(${event}):`, e),
      );
      return () => {
        gone = true;
        if (sub != null) {
          subs.delete(sub);
          bridge.request("events.unsubscribe", { sub }).catch(() => {});
        }
      };
    },
    toast: (t) => void bridge.request("ui.toast", { ...t }).catch((e) => console.error("[plugin] toast:", e)),
    dialog: (d) => bridge.request<string | null>("ui.dialog", { ...d }),
    open: (u) => bridge.request<boolean>("ui.open", { url: u }),
    broadcastInvalidate: (key) => void bridge.request("invalidate", { key }).catch(() => {}),
  };

  return {
    backend,
    local,
    onPush(p) {
      if (p.push !== "event") return;
      const h = subs.get(p.sub);
      if (!h) return;
      try {
        h(p.event);
      } catch (e) {
        console.error("[plugin] event handler failed", e);
      }
    },
  };
}
