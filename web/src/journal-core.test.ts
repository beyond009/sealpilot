import { describe, expect, it, vi } from "vitest";
import { announce, applyToNotes, applyToPlans, noteId, onJournalChange, type PositionPlan, type TripNote } from "./journal-core";

const note = (key: string, tags: string[]): TripNote => ({ account_id: 1, key, note: "", tags, plan: null });
const plan: PositionPlan = { account_id: 1, inst: "BTC-USDT-SWAP", base: "BTC", dir: "long", opened_ms: 5, reason: "r", stop: 95, target: null };

describe("the page follows the journal plugins' edits", () => {
  it("applies saved, cleared and renamed notes", () => {
    let m = new Map<string, TripNote>();
    m = applyToNotes(m, { kind: "note", note: note("a", ["my setup", "fomo"]), removed: false });
    m = applyToNotes(m, { kind: "note", note: note("b", ["x"]), removed: false });
    m = applyToNotes(m, { kind: "note", note: note("b", []), removed: true });
    expect([...m.keys()]).toEqual([noteId(1, "a")]);
    m = applyToNotes(m, { kind: "rename", from: "my setup", to: " fomo " });
    expect(m.get(noteId(1, "a"))?.tags).toEqual(["fomo"]);
  });

  it("applies saved and cleared plans", () => {
    let p = applyToPlans([], { kind: "plan", plan, removed: false });
    p = applyToPlans(p, { kind: "plan", plan: { ...plan, reason: "s" }, removed: false });
    expect(p).toHaveLength(1);
    expect(p[0].reason).toBe("s");
    expect(applyToPlans(p, { kind: "plan", plan, removed: true })).toEqual([]);
  });

  it("delivers announcements until unsubscribed", () => {
    const f = vi.fn();
    const off = onJournalChange(f);
    announce({ kind: "tags", tags: { tags: ["a"], hidden_presets: [] } });
    off();
    announce({ kind: "tags", tags: { tags: [], hidden_presets: [] } });
    expect(f).toHaveBeenCalledTimes(1);
  });
});
