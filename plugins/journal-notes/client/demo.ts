// The demo build's stand-in for journal.notes's routes (gathered by web/src/demo/plugins.ts; never in the app build).
// The made-up notes and tag list moved here from web/src/demo/handler.ts unchanged.
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { TRIPS } from "../../../web/src/demo/data";
import type { TagSettings, TripNote } from "../../../web/src/journal-core";

// A few notes on recent made-up trades, so the notes part shows something.
let tripNotes: TripNote[] = TRIPS.slice(0, 40)
  .filter((_, i) => i % 6 === 1)
  .map((t, i) => {
    const off = t.rules.length > 0;
    return {
      account_id: t.account_id,
      key: t.key,
      note: off
        ? ["Saw it run and jumped in without a stop. Exactly the trade I keep saying I won't take.", "Down early, added instead of cutting. Waited for it to come back."][i % 2]
        : ["Clean retest of the range high, stop under the wick, took half at 2R.", ""][i % 2],
      tags: off ? (i % 2 ? ["addedLoser", "heldTooLong"] : ["chase", "fomo"]) : ["plan", "pullback"],
      plan: !off,
      // A planned stop 1% away on the trades marked to plan, so the R figures show.
      stop: off ? null : Number((t.dir === "long" ? t.entry_px * 0.99 : t.entry_px * 1.01).toPrecision(6)),
      updated_at: t.closed_ms + 3_600_000,
    };
  });
let tagSettings: TagSettings = { tags: ["range fade"], hidden_presets: [] };

const demo: PluginDemo = {
  route(key, _q, b) {
    switch (key) {
      case "GET /notes":
        return tripNotes;
      case "PUT /notes": {
        const n = b as unknown as TripNote;
        const rest = tripNotes.filter((x) => !(x.account_id === n.account_id && x.key === n.key));
        const empty = !n.note?.trim() && !(n.tags ?? []).length && (n.plan ?? null) === null && !n.stop;
        tripNotes = empty ? rest : [...rest, { ...n, updated_at: Date.now() }];
        return empty ? null : n;
      }
      case "GET /tags":
        return tagSettings;
      case "PUT /tags":
        tagSettings = b as unknown as TagSettings;
        return tagSettings;
      case "POST /tags/rename": {
        const from = String(b.from);
        const to = String(b.to).trim();
        tagSettings = { ...tagSettings, tags: tagSettings.tags.map((x) => (x === from ? to : x)) };
        tripNotes = tripNotes.map((n) => ({ ...n, tags: n.tags.map((x) => (x === from ? to : x)) }));
        return tagSettings;
      }
    }
    return undefined;
  },
};

export default demo;
