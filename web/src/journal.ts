// Trade notes: what the user wrote about a closed trade (a note, tags, followed the plan or not),
// saved on the server shortly after each edit. Borrowed from SealHelm's trade journal.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "./api";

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
const SAVE_DELAY_MS = 700;

export const noteId = (account: number, key: string) => `${account}-${key}`;
export const cleanTag = (tag: string) => tag.trim().replace(/^#+/, "").replace(/\s+/g, " ").trim().slice(0, MAX_TAG_LENGTH);
/** Whether anything is written about the trade: a note, a tag, or whether it followed the plan. */
export const isReviewed = (n: TripNote | undefined) => !!n && (!!n.note.trim() || n.tags.length > 0 || n.plan !== null);
export const isPreset = (tag: string) => (PRESET_TAGS as readonly string[]).includes(tag);

export type SaveState = "idle" | "saving" | "saved" | "failed";

/** All notes, the tag list, and the edits to both. */
export function useJournal() {
  const [notes, setNotes] = useState<Map<string, TripNote>>(new Map());
  const [tagSettings, setTagSettings] = useState<TagSettings>({ tags: [], hidden_presets: [] });
  const [saveState, setSaveState] = useState<Record<string, SaveState>>({});
  const [observed, setObserved] = useState<ObservedStop[]>([]);
  const [plans, setPlans] = useState<PositionPlan[]>([]);
  // Edits waiting to be saved, by note or plan id: where they go and what is sent.
  const pending = useRef(new Map<string, { path: string; body: unknown; timer: ReturnType<typeof setTimeout> }>());

  useEffect(() => {
    api<TripNote[]>("GET", "/trade/notes").then((rows) => setNotes(new Map(rows.map((n) => [noteId(n.account_id, n.key), n]))), () => {});
    api<TagSettings>("GET", "/journal/tags").then(setTagSettings, () => {});
    api<ObservedStop[]>("GET", "/trade/observed-stops").then(setObserved, () => {});
    api<PositionPlan[]>("GET", "/plans").then(setPlans, () => {});
  }, []);

  const send = useCallback((id: string) => {
    const entry = pending.current.get(id);
    if (!entry) return;
    pending.current.delete(id);
    clearTimeout(entry.timer);
    setSaveState((s) => ({ ...s, [id]: "saving" }));
    api<unknown>("PUT", entry.path, entry.body).then(
      () => setSaveState((s) => (pending.current.has(id) ? s : { ...s, [id]: "saved" })),
      () => setSaveState((s) => ({ ...s, [id]: "failed" })),
    );
  }, []);

  // Notes still waiting go out when the page is left.
  useEffect(() => {
    const flush = () => [...pending.current.keys()].forEach(send);
    window.addEventListener("pagehide", flush);
    return () => {
      window.removeEventListener("pagehide", flush);
      flush();
    };
  }, [send]);

  const change = useCallback(
    (account: number, key: string, update: (n: TripNote) => TripNote) => {
      const id = noteId(account, key);
      setNotes((prev) => {
        const before = prev.get(id) ?? { account_id: account, key, note: "", tags: [], plan: null, stop: null };
        const after = update(before);
        const next = new Map(prev);
        if (isReviewed(after) || after.stop) next.set(id, after);
        else next.delete(id);
        const old = pending.current.get(id);
        if (old) clearTimeout(old.timer);
        pending.current.set(id, { path: "/trade/notes", body: after, timer: setTimeout(() => send(id), SAVE_DELAY_MS) });
        return next;
      });
    },
    [send],
  );

  const planOf = useCallback((t: PositionRef) => matchOpen(plans, t), [plans]);
  /** Edit the plan of an open position (found by its exact open time; a new one is made if none). */
  const changePlan = useCallback(
    (pos: PositionRef & { inst: string }, update: (p: PositionPlan) => PositionPlan) => {
      const id = planId(pos);
      setPlans((prev) => {
        const i = prev.findIndex((p) => planId(p) === id);
        const before = i >= 0 ? prev[i] : { account_id: pos.account_id, inst: pos.inst, base: pos.base, dir: pos.dir, opened_ms: pos.opened_ms, reason: "", stop: null, target: null };
        const after = update(before);
        const next = i >= 0 ? prev.map((p, j) => (j === i ? after : p)) : [after, ...prev];
        const old = pending.current.get(id);
        if (old) clearTimeout(old.timer);
        pending.current.set(id, { path: "/plans", body: after, timer: setTimeout(() => send(id), SAVE_DELAY_MS) });
        return planWritten(after) ? next : next.filter((p) => planId(p) !== id);
      });
    },
    [send],
  );

  const putTags = useCallback((t: TagSettings) => {
    setTagSettings(t);
    api<TagSettings>("PUT", "/journal/tags", t).then(setTagSettings, () => {});
  }, []);

  /** Add a tag to the list (a hidden preset comes back); returns the tag as stored, or "". */
  const addTag = useCallback(
    (raw: string) => {
      const tag = cleanTag(raw);
      if (!tag) return "";
      if (isPreset(tag)) {
        if (tagSettings.hidden_presets.includes(tag)) putTags({ ...tagSettings, hidden_presets: tagSettings.hidden_presets.filter((x) => x !== tag) });
      } else if (!tagSettings.tags.includes(tag)) putTags({ ...tagSettings, tags: [...tagSettings.tags, tag] });
      return tag;
    },
    [tagSettings, putTags],
  );
  const removeTag = useCallback((tag: string) => putTags({ ...tagSettings, tags: tagSettings.tags.filter((x) => x !== tag) }), [tagSettings, putTags]);
  const setPresetHidden = useCallback(
    (tag: string, hidden: boolean) =>
      putTags({ ...tagSettings, hidden_presets: hidden ? [...new Set([...tagSettings.hidden_presets, tag])] : tagSettings.hidden_presets.filter((x) => x !== tag) }),
    [tagSettings, putTags],
  );
  /** Rename one of the user's tags here and on every trade (the server does both together). */
  const renameTag = useCallback(async (from: string, to: string) => {
    const t = await api<TagSettings>("POST", "/journal/tags/rename", { from, to });
    const clean = cleanTag(to);
    setTagSettings(t);
    setNotes((prev) => {
      const next = new Map(prev);
      for (const [id, n] of prev) if (n.tags.includes(from)) next.set(id, { ...n, tags: [...new Set(n.tags.map((x) => (x === from ? clean : x)))] });
      return next;
    });
  }, []);

  const shownTags = useMemo(() => [...PRESET_TAGS.filter((p) => !tagSettings.hidden_presets.includes(p)), ...tagSettings.tags], [tagSettings]);
  /** What a picker offers: the shown tags, then any the trade carries that are in neither. */
  const offered = useCallback((selected: readonly string[]) => [...shownTags, ...selected.filter((x) => !shownTags.includes(x))], [shownTags]);

  const observedOf = useCallback(
    (t: PositionRef) => matchOpen(observed, t)?.stop_px ?? null,
    [observed],
  );
  const stopOf = useCallback(
    (t: { account_id: number; key: string; base: string; dir: string; opened_ms: number }): PlannedStop | null => {
      const written = notes.get(noteId(t.account_id, t.key))?.stop;
      if (written) return { px: written, source: "note" };
      const planned = matchOpen(plans, t)?.stop;
      if (planned) return { px: planned, source: "plan" };
      const seen = observedOf(t);
      return seen ? { px: seen, source: "monitor" } : null;
    },
    [notes, plans, observedOf],
  );

  return { notes, change, saveState, stopOf, observedOf, plans, planOf, changePlan, tagSettings, shownTags, offered, addTag, removeTag, renameTag, setPresetHidden };
}

export type Journal = ReturnType<typeof useJournal>;
