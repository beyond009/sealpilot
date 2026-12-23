import type { AlertRow, LiveTrip, LiveView, MarkDelta, TripRisk } from "./api";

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

/**
 * Resolve a position's stop trigger price: prefers exact `risk.stop_px` from SSE snapshot,
 * otherwise falls back to the implied trigger derived from `entry`, `qty`, `stop_frac`, and `stop_loss`.
 */
export function impliedStopPx(p: LiveTrip, risk?: TripRisk): number | null {
  if (risk?.stop_px && Number.isFinite(risk.stop_px) && risk.stop_px > 0) return risk.stop_px;
  if (p.stop_frac > 0 && p.stop_loss > 0 && p.qty > 0 && p.entry > 0) {
    const gap = p.stop_loss / (p.qty * p.stop_frac);
    const px = p.dir === "long" ? p.entry - gap : p.entry + gap;
    return Number.isFinite(px) && px > 0 ? px : null;
  }
  return null;
}

/**
 * Distance from current mark price to an adverse target (stop-loss or liquidation) as a fraction.
 * Positive means mark has not reached the target yet.
 */
export function adverseDistPct(dir: "long" | "short", mark: number, targetPx: number | null | undefined): number | null {
  if (!Number.isFinite(mark) || mark <= 0 || targetPx == null || !Number.isFinite(targetPx) || targetPx <= 0) {
    return null;
  }
  return dir === "long" ? (mark - targetPx) / mark : (targetPx - mark) / mark;
}

/**
 * Directional price move from entry to mark as a fraction (positive = favorable).
 */
export function priceMovePct(dir: "long" | "short", entry: number, mark: number): number | null {
  if (!Number.isFinite(entry) || entry <= 0 || !Number.isFinite(mark) || mark <= 0) return null;
  return dir === "long" ? (mark - entry) / entry : (entry - mark) / entry;
}
