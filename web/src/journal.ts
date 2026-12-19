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
  const pending = useRef(new Map<string, { note: TripNote; timer: ReturnType<typeof setTimeout> }>());

  useEffect(() => {
    api<TripNote[]>("GET", "/trade/notes").then((rows) => setNotes(new Map(rows.map((n) => [noteId(n.account_id, n.key), n]))), () => {});
    api<TagSettings>("GET", "/journal/tags").then(setTagSettings, () => {});
  }, []);

  const send = useCallback((id: string) => {
    const entry = pending.current.get(id);
    if (!entry) return;
    pending.current.delete(id);
    clearTimeout(entry.timer);
    setSaveState((s) => ({ ...s, [id]: "saving" }));
    api<TripNote | null>("PUT", "/trade/notes", entry.note).then(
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
        pending.current.set(id, { note: after, timer: setTimeout(() => send(id), SAVE_DELAY_MS) });
        return next;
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

  return { notes, change, saveState, tagSettings, shownTags, offered, addTag, removeTag, renameTag, setPresetHidden };
}

export type Journal = ReturnType<typeof useJournal>;
