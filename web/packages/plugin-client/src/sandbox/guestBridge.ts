import { parseHostMessage, type BridgePush, type Op } from "../protocol";

export class BridgeCallError extends Error {
  constructor(
    readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = code === "denied" ? "PermissionError" : "BridgeCallError";
  }
}

export interface ParentLike {
  postMessage(message: unknown, targetOrigin: string): void;
}

export interface SelfLike {
  addEventListener(type: "message", h: (e: MessageEvent) => void): void;
}

/** The frame's end of the bridge. Only messages from the parent window are read. */
export class GuestBridge {
  // id 0 is the bootstrap's hello and id 1 its boot error report.
  private next = 2;
  private pending = new Map<number, { resolve: (v: unknown) => void; reject: (e: unknown) => void }>();
  private pushHandlers = new Set<(p: BridgePush) => void>();

  constructor(
    private readonly parent: ParentLike,
    self: SelfLike,
  ) {
    self.addEventListener("message", (e) => {
      if (e.source !== this.parent) return;
      const m = parseHostMessage(e.data);
      if (!m) return;
      if ("push" in m) {
        for (const h of [...this.pushHandlers]) h(m);
        return;
      }
      const p = this.pending.get(m.id);
      if (!p) return;
      this.pending.delete(m.id);
      if (m.ok) p.resolve(m.value);
      else p.reject(new BridgeCallError(m.error.code, m.error.message));
    });
  }

  request<T = unknown>(op: Op, args: Record<string, unknown> = {}): Promise<T> {
    const id = this.next++;
    return new Promise<T>((resolve, reject) => {
      this.pending.set(id, { resolve: resolve as (v: unknown) => void, reject });
      this.parent.postMessage({ v: 1, id, op, args }, "*");
    });
  }

  onPush(h: (p: BridgePush) => void): () => void {
    this.pushHandlers.add(h);
    return () => this.pushHandlers.delete(h);
  }
}
