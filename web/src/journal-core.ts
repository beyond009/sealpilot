// The journal's shared vocabulary: the shapes of notes, tags, plans and stops, and the pure helpers the page and
// the journal plugins (journal.notes, journal.plans; their browser parts import this file) both use. No React, no
// requests, no styles here.

export type TripNote = { account_id: number; key: string; note: string; tags: string[]; plan: boolean | null; stop?: number | null; updated_at?: number };

/**
 * What the planned stop risked, and the trade's result in R (net ÷ that risk). The risk is the
 * largest size held times the distance from the average entry to the stop. A stop on the wrong side
 * of the entry gives `wrongSide` and no R.
 */
export function riskOf(trip: { dir: "long" | "short"; entry_px: number; notional: number; net: number }, stop: number | null | undefined) {
  if (!stop || !(stop > 0) || !(trip.entry_px > 0)) return null;
  const wrongSide = trip.dir === "long" ? stop >= trip.entry_px : stop <= trip.entry_px;
  if (wrongSide) return { wrongSide, risk: 0, r: null };
  const risk = (trip.notional * Math.abs(trip.entry_px - stop)) / trip.entry_px;
  return { wrongSide, risk, r: risk > 0 ? trip.net / risk : null };
}
export const formatR = (r: number) => `${r > 0 ? "+" : r < 0 ? "−" : ""}${Math.abs(r).toFixed(2)}R`;
export type TagSettings = { tags: string[]; hidden_presets: string[] };
/** The first loss-side stop the live monitor saw on a position it watched. */
export type ObservedStop = { account_id: number; base: string; dir: string; opened_ms: number; stop_px: number };
/** A trade's planned stop: written in its notes, else in the plan made while it was open, else the one the monitor saw. */
export type PlannedStop = { px: number; source: "note" | "plan" | "monitor" };
/** The plan written while a position was open (why in, stop, target). */
export type PositionPlan = { account_id: number; inst: string; base: string; dir: string; opened_ms: number; reason: string; stop: number | null; target: number | null; updated_at?: number };
/** Where a live position or a closed trade is: what plans and monitor records are matched on. */
export type PositionRef = { account_id: number; base: string; dir: string; opened_ms: number };
export const planId = (p: PositionRef) => `plan:${p.account_id}:${p.base}:${p.dir}:${p.opened_ms}`;
export const planWritten = (p: PositionPlan | undefined) => !!p && (!!p.reason.trim() || !!p.stop || !!p.target);

/** The record closest in open time to the position, within a few minutes. */
export function matchOpen<T extends PositionRef>(list: readonly T[], t: PositionRef): T | undefined {
  let best: T | undefined;
  for (const o of list) {
    if (o.account_id !== t.account_id || o.base !== t.base || o.dir !== t.dir) continue;
    const d = Math.abs(o.opened_ms - t.opened_ms);
    if (d <= OBSERVED_MATCH_MS && (!best || d < Math.abs(best.opened_ms - t.opened_ms))) best = o;
  }
  return best;
}
/** The live open time and the history's first fill can differ by a little (as in the trial scorecard). */
const OBSERVED_MATCH_MS = 3 * 60_000;

/** Preset tags (named in i18n as tag_<id>); the user can hide any and add their own. */
export const PRESET_TAGS = ["plan", "breakout", "pullback", "reversal", "chase", "fomo", "revenge", "addedLoser", "movedStop", "earlyExit", "heldTooLong"] as const;
export const MAX_TAG_LENGTH = 24;
export const MAX_TAGS_PER_TRADE = 12;
export const MAX_NOTE_LENGTH = 4000;
/** How long an edit waits before it is saved. */
export const SAVE_DELAY_MS = 700;

export const noteId = (account: number, key: string) => `${account}-${key}`;
export const cleanTag = (tag: string) => tag.trim().replace(/^#+/, "").replace(/\s+/g, " ").trim().slice(0, MAX_TAG_LENGTH);
/** Whether anything is written about the trade: a note, a tag, or whether it followed the plan. */
export const isReviewed = (n: TripNote | undefined) => !!n && (!!n.note.trim() || n.tags.length > 0 || n.plan !== null);
export const isPreset = (tag: string) => (PRESET_TAGS as readonly string[]).includes(tag);

export type SaveState = "idle" | "saving" | "saved" | "failed";

/** Where the journal plugins' routes are. */
export const NOTES_API = "/p/journal.notes";
export const PLANS_API = "/p/journal.plans";

/**
 * What a journal plugin's browser part tells the page after a change (a window event, so the page's own read of
 * the journal follows at once): a note saved or cleared, the tag list, a tag renamed, a plan saved or cleared.
 */
export type JournalChange =
  | { kind: "note"; note: TripNote; removed: boolean }
  | { kind: "tags"; tags: TagSettings }
  | { kind: "rename"; from: string; to: string }
  | { kind: "plan"; plan: PositionPlan; removed: boolean };
export const JOURNAL_EVENT = "sealpilot:journal";
export function announce(c: JournalChange) {
  window.dispatchEvent(new CustomEvent<JournalChange>(JOURNAL_EVENT, { detail: c }));
}
export function onJournalChange(f: (c: JournalChange) => void): () => void {
  const h = (e: Event) => f((e as CustomEvent<JournalChange>).detail);
  window.addEventListener(JOURNAL_EVENT, h);
  return () => window.removeEventListener(JOURNAL_EVENT, h);
}
/** Applies a change to a notes map (by noteId). */
export function applyToNotes(prev: Map<string, TripNote>, c: JournalChange): Map<string, TripNote> {
  if (c.kind === "note") {
    const next = new Map(prev);
    const id = noteId(c.note.account_id, c.note.key);
    if (c.removed) next.delete(id);
    else next.set(id, c.note);
    return next;
  }
  if (c.kind === "rename") {
    const to = cleanTag(c.to);
    const next = new Map(prev);
    for (const [id, n] of prev) if (n.tags.includes(c.from)) next.set(id, { ...n, tags: [...new Set(n.tags.map((x) => (x === c.from ? to : x)))] });
    return next;
  }
  return prev;
}
/** Applies a change to a plan list. */
export function applyToPlans(prev: PositionPlan[], c: JournalChange): PositionPlan[] {
  if (c.kind !== "plan") return prev;
  const id = planId(c.plan);
  const i = prev.findIndex((p) => planId(p) === id);
  if (c.removed) return prev.filter((p) => planId(p) !== id);
  return i >= 0 ? prev.map((p, j) => (j === i ? c.plan : p)) : [c.plan, ...prev];
}
