// The page's read of the journal, for the parts of the trades and live pages that are not a plugin's: the notes
// filter, the search, the facts row, tag stats, the marks on each row, the R figures and the plan column.
//
// The journal itself is two built-in plugins. journal.notes writes the notes and tags (its editor is the
// trade.panel contribution "notes" and the live.section "recent-closes"); journal.plans writes the plans (the
// live.position editor). This hook only reads, through their routes, and follows their edits at once through the
// window event they send (see journal-core.ts). While a plugin is off its part reads as empty and `notesOn` or
// `plansOn` is false, so the page hides what belongs to it; the data stays on the server.
import { useCallback, useEffect, useMemo, useState } from "react";
import { usePluginStatuses } from "@sealpilot/plugin-client/host";
import { api } from "./api";
import {
  NOTES_API,
  PLANS_API,
  PRESET_TAGS,
  applyToNotes,
  applyToPlans,
  matchOpen,
  noteId,
  onJournalChange,
  type ObservedStop,
  type PlannedStop,
  type PositionPlan,
  type PositionRef,
  type TagSettings,
  type TripNote,
} from "./journal-core";
import "./journal.css";

export * from "./journal-core";

const EMPTY_TAGS: TagSettings = { tags: [], hidden_presets: [] };

/** Whether a plugin's browser part is running (it is on, and the page loaded it). */
function usePluginOn(id: string) {
  return usePluginStatuses().some((s) => s.id === id && s.state === "active");
}

/** All notes, the tag list, the plans and the stops the monitor saw; read-only. */
export function useJournal() {
  const notesOn = usePluginOn("journal.notes");
  const plansOn = usePluginOn("journal.plans");
  const [notes, setNotes] = useState<Map<string, TripNote>>(new Map());
  const [tagSettings, setTagSettings] = useState<TagSettings>(EMPTY_TAGS);
  const [observed, setObserved] = useState<ObservedStop[]>([]);
  const [plans, setPlans] = useState<PositionPlan[]>([]);

  useEffect(() => {
    if (!notesOn) {
      setNotes(new Map());
      setTagSettings(EMPTY_TAGS);
      return;
    }
    api<TripNote[]>("GET", `${NOTES_API}/notes`).then((rows) => setNotes(new Map(rows.map((n) => [noteId(n.account_id, n.key), n]))), () => {});
    api<TagSettings>("GET", `${NOTES_API}/tags`).then(setTagSettings, () => {});
  }, [notesOn]);
  useEffect(() => {
    if (!plansOn) {
      setPlans([]);
      return;
    }
    api<PositionPlan[]>("GET", `${PLANS_API}/plans`).then(setPlans, () => {});
  }, [plansOn]);
  useEffect(() => {
    api<ObservedStop[]>("GET", "/trade/observed-stops").then(setObserved, () => {});
  }, []);
  // The plugins' editors say what they changed.
  useEffect(
    () =>
      onJournalChange((c) => {
        if (c.kind === "tags") setTagSettings(c.tags);
        else if (c.kind === "plan") setPlans((p) => applyToPlans(p, c));
        else {
          setNotes((n) => applyToNotes(n, c));
          if (c.kind === "rename") setTagSettings((t) => ({ ...t, tags: t.tags.map((x) => (x === c.from ? c.to : x)) }));
        }
      }),
    [],
  );

  const planOf = useCallback((t: PositionRef) => matchOpen(plans, t), [plans]);
  const shownTags = useMemo(() => [...PRESET_TAGS.filter((p) => !tagSettings.hidden_presets.includes(p)), ...tagSettings.tags], [tagSettings]);
  const observedOf = useCallback((t: PositionRef) => matchOpen(observed, t)?.stop_px ?? null, [observed]);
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

  return { notesOn, plansOn, notes, stopOf, observedOf, plans, planOf, tagSettings, shownTags };
}

export type Journal = ReturnType<typeof useJournal>;
