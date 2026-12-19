// @sealpilot/plugin-client: what plugin code imports. Safe in the page and inside a sandbox frame.
import type { PluginDefinition } from "./types";

/** Declares a plugin's browser part. The same object runs in the page (official) or in a sandbox frame. */
export function definePlugin<D extends PluginDefinition>(def: D): D {
  if (!def || typeof def !== "object" || typeof def.id !== "string" || typeof def.apply !== "function")
    throw new TypeError("definePlugin needs {id, apply}");
  return def;
}

export { SLOTS_V1, PermissionError } from "./types";
export type {
  ClientManifest,
  DialogAction,
  DialogOptions,
  Dispose,
  I18nBundles,
  KernelEvent,
  Lang,
  PluginCtx,
  PluginDefinition,
  SlotName,
  SlotSpec,
  Theme,
  ToastOptions,
} from "./types";
export { usePlugin, useRemote, useEvent, useT, useHostEnv } from "./react";
export type { UseRemoteOptions, UseRemoteResult } from "./react";
export type { RemoteState } from "./remote";
