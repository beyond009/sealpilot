// What one proposed rule change does, for the coach's diff: a number up or down (and by how much), a rule switched
// on or off, items added to or removed from a list. And the changes that put applied ones back.

export type Delta =
  | { kind: "up" | "down"; pct: number | null }
  | { kind: "on" | "off" }
  | { kind: "list"; added: string[]; removed: string[] }
  | { kind: "same" | "other" };

export function deltaOf(from: unknown, to: unknown): Delta {
  if (typeof from === "number" && typeof to === "number") {
    if (from === to) return { kind: "same" };
    return { kind: to > from ? "up" : "down", pct: from === 0 ? null : Math.round(((to - from) / Math.abs(from)) * 100) };
  }
  if (typeof to === "boolean") return from === to ? { kind: "same" } : { kind: to ? "on" : "off" };
  if (Array.isArray(to)) {
    const a = (Array.isArray(from) ? from : []).map(String);
    const b = to.map(String);
    const added = b.filter((x) => !a.includes(x));
    const removed = a.filter((x) => !b.includes(x));
    return added.length || removed.length ? { kind: "list", added, removed } : { kind: "same" };
  }
  return JSON.stringify(from) === JSON.stringify(to) ? { kind: "same" } : { kind: "other" };
}

/** The changes that undo `applied`: each field back to the value it had. */
export function undoOf(applied: { field: string; from: unknown }[]) {
  return applied.map((c) => ({ field: c.field, to: c.from }));
}
