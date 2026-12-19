// The postMessage bridge between a sandboxed plugin frame (guest) and the host page.
//
//   guest -> host  request  {v: 1, id, op, args}
//   host  -> guest reply    {v: 1, id, ok: true, value} | {v: 1, id, ok: false, error: {code, message}}
//   host  -> guest push     {v: 1, push: "env" | "props" | "event" | "invalidate", ...}
//
// id 0 is the bootstrap's frame.hello; the runtime numbers its requests from 1.
import type { HostEnv } from "./env";
import type { ClientManifest, KernelEvent } from "./types";

export const PROTOCOL_VERSION = 1 as const;

export const OPS = [
  "frame.hello",
  "frame.ready",
  "frame.error",
  "frame.resize",
  "slots.register",
  "slots.unregister",
  "remote.call",
  "events.subscribe",
  "events.unsubscribe",
  "ui.toast",
  "ui.dialog",
  "ui.open",
  "invalidate",
] as const;
export type Op = (typeof OPS)[number];

export interface BridgeRequest {
  v: 1;
  id: number;
  op: string;
  args: Record<string, unknown>;
}

export interface BridgeError {
  code: "denied" | "unknown_op" | "bad_args" | "rate_limited" | "not_ready" | "remote" | "failed";
  message: string;
}

export type BridgeReply = { v: 1; id: number; ok: true; value?: unknown } | { v: 1; id: number; ok: false; error: BridgeError };

export type BridgePush =
  | { v: 1; push: "env"; env: HostEnv }
  | { v: 1; push: "props"; props: Record<string, unknown> }
  | { v: 1; push: "event"; sub: number; event: KernelEvent }
  | { v: 1; push: "invalidate"; key: string };

export type FrameRole = "main" | "render";

/** The reply to frame.hello: everything a frame needs to start. */
export interface HelloValue {
  runtime: string;
  css: string;
  bundle: string;
  manifest: ClientManifest;
  name: string;
  role: FrameRole;
  target?: { name: string; key: string };
  props?: Record<string, unknown>;
  env: HostEnv;
}

export const MAX_ID = 2 ** 31;
const OP_RE = /^[a-z]+(\.[a-z]+)?$/;

/** Shape check for a guest request. Anything else is dropped without a reply. */
export function parseRequest(data: unknown): BridgeRequest | null {
  if (!data || typeof data !== "object" || Array.isArray(data)) return null;
  const d = data as Record<string, unknown>;
  if (d.v !== PROTOCOL_VERSION) return null;
  if (typeof d.id !== "number" || !Number.isInteger(d.id) || d.id < 0 || d.id > MAX_ID) return null;
  if (typeof d.op !== "string" || d.op.length > 40 || !OP_RE.test(d.op)) return null;
  if (d.args !== undefined && (typeof d.args !== "object" || d.args === null || Array.isArray(d.args))) return null;
  return { v: 1, id: d.id, op: d.op, args: (d.args as Record<string, unknown>) ?? {} };
}

export const isOp = (op: string): op is Op => (OPS as readonly string[]).includes(op);

/** Shape check for what the host sends into a frame. */
export function parseHostMessage(data: unknown): BridgeReply | BridgePush | null {
  if (!data || typeof data !== "object") return null;
  const d = data as Record<string, unknown>;
  if (d.v !== PROTOCOL_VERSION) return null;
  if (typeof d.push === "string") {
    if (d.push === "env" && d.env && typeof d.env === "object") return d as BridgePush;
    if (d.push === "props" && d.props && typeof d.props === "object") return d as BridgePush;
    if (d.push === "event" && typeof d.sub === "number" && d.event && typeof d.event === "object") return d as BridgePush;
    if (d.push === "invalidate" && typeof d.key === "string") return d as BridgePush;
    return null;
  }
  if (typeof d.id !== "number" || typeof d.ok !== "boolean") return null;
  if (!d.ok && (!d.error || typeof d.error !== "object")) return null;
  return d as BridgeReply;
}
