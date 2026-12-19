// Browser part of journal.notes:
// - the notes in a trade's detail on the trades page and in the live page's recent closes (slot trade.panel, key
//   "notes", props {account, trade, trip});
// - the trades closed in the last day on the live page (slot live.section, key "recent-closes", props
//   {label, Chart}).
// The page keeps its own read of the notes for its filters, facts and row marks (web/src/journal.ts); the editor
// tells it about every change.
import { definePlugin } from "@sealpilot/plugin-client";
import type { TripRow } from "../../../web/src/api";
import { strings } from "./i18n";
import { TradeNotes } from "./notes";
import { RecentCloses, type RecentProps } from "./recent";
import { preload } from "./store";

function Panel({ trip }: { trip?: TripRow }) {
  return trip ? <TradeNotes trip={trip} /> : null;
}

export default definePlugin({
  id: "journal.notes",
  i18n: strings,
  apply(ctx) {
    preload();
    // First in the trade's detail, where the notes always were.
    ctx.slots.register<{ trip?: TripRow }>({ name: "trade.panel", key: "notes", order: 0 }, Panel);
    ctx.slots.register<RecentProps>({ name: "live.section", key: "recent-closes", order: 10 }, RecentCloses);
  },
});
