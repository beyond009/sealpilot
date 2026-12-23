import type { AlertRow, LiveView, MarkDelta } from "./api";

/**
 * Apply incremental mark-price deltas to the current LiveView immutably.
 * Returns the original reference when no trip matches or changes.
 */
export function applyMarksDelta(
  view: LiveView | null | undefined,
  ts: number,
  updates: MarkDelta[],
): LiveView | null | undefined {
  if (!view || updates.length === 0) return view;
  const byKey = new Map<string, MarkDelta>();
  for (const u of updates) byKey.set(u.key, u);
  let changed = false;
  const trips = view.trips.map((t) => {
    const u = byKey.get(t.key);
    if (!u) return t;
    if (t.mark === u.mark && t.upl === u.upl && t.notional === u.notional) return t;
    changed = true;
    return { ...t, mark: u.mark, upl: u.upl, notional: u.notional };
  });
  if (!changed) return view;
  return { ...view, ts: Math.max(view.ts, ts), trips };
}

/**
 * Prepend or update an alert row by id, sorted newest-first (descending id), capped at `limit`.
 */
export function mergeAlert(prev: AlertRow[], incoming: AlertRow, limit = 100): AlertRow[] {
  const next = prev.filter((a) => a.id !== incoming.id);
  next.push(incoming);
  next.sort((a, b) => b.id - a.id);
  return next.length > limit ? next.slice(0, limit) : next;
}
