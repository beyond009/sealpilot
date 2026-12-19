// journal.notes in the browser: the notes and tags being edited, saved shortly after each edit. One store for every
// place the editor shows (a trade's detail, the live page's recent closes); it loads when the first of them mounts
// and sends what is still waiting when the last one goes or the page is left. Every change is also announced to the
// page (journal-core.ts), whose own read of the journal follows at once.
import { useCallback, useMemo, useSyncExternalStore } from "react";
import { api } from "../../../web/src/api";
import {
  NOTES_API,
  PLANS_API,
  PRESET_TAGS,
  SAVE_DELAY_MS,
  announce,
  applyToPlans,
  cleanTag,
  isPreset,
  isReviewed,
  matchOpen,
  noteId,
  onJournalChange,
  type ObservedStop,
  type PositionPlan,
  type PositionRef,
  type SaveState,
  type TagSettings,
  type TripNote,
} from "../../../web/src/journal-core";

interface State {
  notes: Map<string, TripNote>;
  tagSettings: TagSettings;
  saveState: Record<string, SaveState>;
  observed: ObservedStop[];
  /** journal.plans's plans, read for the recap and the stop fallback (none while it is off). */
  plans: PositionPlan[];
}

const EMPTY: State = { notes: new Map(), tagSettings: { tags: [], hidden_presets: [] }, saveState: {}, observed: [], plans: [] };
let state: State = EMPTY;
const listeners = new Set<() => void>();
let users = 0;
const pending = new Map<string, { body: TripNote; timer: ReturnType<typeof setTimeout> }>();
let stopListening: (() => void) | null = null;

function set(update: (s: State) => State) {
  state = update(state);
  listeners.forEach((l) => l());
}

function load() {
  api<TripNote[]>("GET", `${NOTES_API}/notes`).then(
    (rows) =>
      set((s) => {
        // Edits still waiting to be saved win over what the server had.
        const next = new Map(rows.map((n) => [noteId(n.account_id, n.key), n]));
        for (const id of pending.keys()) {
          const mine = s.notes.get(id);
          if (mine) next.set(id, mine);
          else next.delete(id);
        }
        return { ...s, notes: next };
      }),
    () => {},
  );
  api<TagSettings>("GET", `${NOTES_API}/tags`).then((t) => set((s) => ({ ...s, tagSettings: t })), () => {});
  api<ObservedStop[]>("GET", "/trade/observed-stops").then((o) => set((s) => ({ ...s, observed: o })), () => {});
  api<PositionPlan[]>("GET", `${PLANS_API}/plans`).then((p) => set((s) => ({ ...s, plans: p })), () => set((s) => ({ ...s, plans: [] })));
}

function send(id: string) {
  const entry = pending.get(id);
  if (!entry) return;
  pending.delete(id);
  clearTimeout(entry.timer);
  set((s) => ({ ...s, saveState: { ...s.saveState, [id]: "saving" } }));
  api<unknown>("PUT", `${NOTES_API}/notes`, entry.body).then(
    () => set((s) => (pending.has(id) ? s : { ...s, saveState: { ...s.saveState, [id]: "saved" } })),
    () => set((s) => ({ ...s, saveState: { ...s.saveState, [id]: "failed" } })),
  );
}

const flush = () => [...pending.keys()].forEach(send);

/** Reads the notes ahead of the first editor (the plugin calls it when it starts), as the page did before. */
export function preload() {
  if (users === 0) load();
}

function subscribe(l: () => void) {
  listeners.add(l);
  if (users++ === 0) {
    load();
    window.addEventListener("pagehide", flush);
    // Plans written meanwhile on the live page (journal.plans announces them).
    stopListening = onJournalChange((c) => {
      if (c.kind === "plan") set((s) => ({ ...s, plans: applyToPlans(s.plans, c) }));
    });
  }
  return () => {
    listeners.delete(l);
    if (--users === 0) {
      window.removeEventListener("pagehide", flush);
      stopListening?.();
      stopListening = null;
      flush();
    }
  };
}

/** Edit one trade's note (saved a moment after the last edit). */
export function change(account: number, key: string, update: (n: TripNote) => TripNote) {
  const id = noteId(account, key);
  const before = state.notes.get(id) ?? { account_id: account, key, note: "", tags: [], plan: null, stop: null };
  const after = update(before);
  const kept = isReviewed(after) || !!after.stop;
  set((s) => {
    const next = new Map(s.notes);
    if (kept) next.set(id, after);
    else next.delete(id);
    return { ...s, notes: next };
  });
  announce({ kind: "note", note: after, removed: !kept });
  const old = pending.get(id);
  if (old) clearTimeout(old.timer);
  pending.set(id, { body: after, timer: setTimeout(() => send(id), SAVE_DELAY_MS) });
}

function putTags(t: TagSettings) {
  set((s) => ({ ...s, tagSettings: t }));
  announce({ kind: "tags", tags: t });
  api<TagSettings>("PUT", `${NOTES_API}/tags`, t).then(
    (saved) => {
      set((s) => ({ ...s, tagSettings: saved }));
      announce({ kind: "tags", tags: saved });
    },
    () => {},
  );
}

/** The notes, the tag list and the edits to both, as the editor uses them. */
export function useNotes() {
  const s = useSyncExternalStore(subscribe, () => state);
  const { tagSettings, notes, plans, observed } = s;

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
    [tagSettings],
  );
  const removeTag = useCallback((tag: string) => putTags({ ...tagSettings, tags: tagSettings.tags.filter((x) => x !== tag) }), [tagSettings]);
  const setPresetHidden = useCallback(
    (tag: string, hidden: boolean) =>
      putTags({ ...tagSettings, hidden_presets: hidden ? [...new Set([...tagSettings.hidden_presets, tag])] : tagSettings.hidden_presets.filter((x) => x !== tag) }),
    [tagSettings],
  );
  /** Rename one of the owner's tags here and on every trade (the server does both). */
  const renameTag = useCallback(async (from: string, to: string) => {
    const t = await api<TagSettings>("POST", `${NOTES_API}/tags/rename`, { from, to });
    const clean = cleanTag(to);
    set((st) => {
      const next = new Map(st.notes);
      for (const [id, n] of st.notes) if (n.tags.includes(from)) next.set(id, { ...n, tags: [...new Set(n.tags.map((x) => (x === from ? clean : x)))] });
      return { ...st, tagSettings: t, notes: next };
    });
    announce({ kind: "rename", from, to: clean });
    announce({ kind: "tags", tags: t });
  }, []);

  const shownTags = useMemo(() => [...PRESET_TAGS.filter((p) => !tagSettings.hidden_presets.includes(p)), ...tagSettings.tags], [tagSettings]);
  /** What a picker offers: the shown tags, then any the trade carries that are in neither. */
  const offered = useCallback((selected: readonly string[]) => [...shownTags, ...selected.filter((x) => !shownTags.includes(x))], [shownTags]);
  const planOf = useCallback((t: PositionRef) => matchOpen(plans, t), [plans]);
  const observedOf = useCallback((t: PositionRef) => matchOpen(observed, t)?.stop_px ?? null, [observed]);

  return { notes, change, saveState: s.saveState, planOf, observedOf, tagSettings, offered, addTag, removeTag, renameTag, setPresetHidden };
}

export type NotesJournal = ReturnType<typeof useNotes>;

