// journal.plans in the browser: the plans being edited, saved shortly after each edit and announced to the page
// (journal-core.ts) and to journal.notes's editor, which reads the plan back next to the closed trade.
import { useSyncExternalStore } from "react";
import { api } from "../../../web/src/api";
import { PLANS_API, SAVE_DELAY_MS, announce, planId, planWritten, type PositionPlan, type PositionRef, type SaveState } from "../../../web/src/journal-core";

interface State {
  plans: PositionPlan[];
  saveState: Record<string, SaveState>;
}

let state: State = { plans: [], saveState: {} };
const listeners = new Set<() => void>();
let users = 0;
const pending = new Map<string, { body: PositionPlan; timer: ReturnType<typeof setTimeout> }>();

function set(update: (s: State) => State) {
  state = update(state);
  listeners.forEach((l) => l());
}

function send(id: string) {
  const entry = pending.get(id);
  if (!entry) return;
  pending.delete(id);
  clearTimeout(entry.timer);
  set((s) => ({ ...s, saveState: { ...s.saveState, [id]: "saving" } }));
  api<unknown>("PUT", `${PLANS_API}/plans`, entry.body).then(
    () => set((s) => (pending.has(id) ? s : { ...s, saveState: { ...s.saveState, [id]: "saved" } })),
    () => set((s) => ({ ...s, saveState: { ...s.saveState, [id]: "failed" } })),
  );
}

const flush = () => [...pending.keys()].forEach(send);

const load = () =>
  api<PositionPlan[]>("GET", `${PLANS_API}/plans`).then(
    // Edits still waiting to be saved win over what the server had.
    (rows) =>
      set((s) => {
        const mine = s.plans.filter((p) => pending.has(planId(p)));
        return { ...s, plans: [...mine, ...rows.filter((p) => !pending.has(planId(p)))] };
      }),
    () => {},
  );

/** Reads the plans ahead of the first editor (the plugin calls it when it starts), as the page did before. */
export function preload() {
  if (users === 0) void load();
}

function subscribe(l: () => void) {
  listeners.add(l);
  if (users++ === 0) {
    void load();
    window.addEventListener("pagehide", flush);
  }
  return () => {
    listeners.delete(l);
    if (--users === 0) {
      window.removeEventListener("pagehide", flush);
      flush();
    }
  };
}

/** Edit the plan of an open position (found by its exact open time; a new one is made if none). */
function changePlan(pos: PositionRef & { inst: string }, update: (p: PositionPlan) => PositionPlan) {
  const id = planId(pos);
  const prev = state.plans;
  const i = prev.findIndex((p) => planId(p) === id);
  const before = i >= 0 ? prev[i] : { account_id: pos.account_id, inst: pos.inst, base: pos.base, dir: pos.dir, opened_ms: pos.opened_ms, reason: "", stop: null, target: null };
  const after = update(before);
  const next = i >= 0 ? prev.map((p, j) => (j === i ? after : p)) : [after, ...prev];
  const kept = planWritten(after);
  set((s) => ({ ...s, plans: kept ? next : next.filter((p) => planId(p) !== id) }));
  announce({ kind: "plan", plan: after, removed: !kept });
  const old = pending.get(id);
  if (old) clearTimeout(old.timer);
  pending.set(id, { body: after, timer: setTimeout(() => send(id), SAVE_DELAY_MS) });
}

export function usePlans() {
  const s = useSyncExternalStore(subscribe, () => state);
  return { plans: s.plans, saveState: s.saveState, changePlan };
}
