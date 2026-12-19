// Browser part of journal.plans: the plan editor in an open position's row on the live page (slot live.position,
// props {pos, maxLoss}). The page shows the plan column and opens the row; this fills it.
import { definePlugin } from "@sealpilot/plugin-client";
import type { LiveTrip } from "../../../web/src/api";
import { strings } from "./i18n";
import { PlanEditor } from "./plan";
import { preload } from "./store";

export default definePlugin({
  id: "journal.plans",
  i18n: strings,
  apply(ctx) {
    preload();
    ctx.slots.register<{ pos: LiveTrip; maxLoss: number }>({ name: "live.position", key: "plan", order: 10 }, PlanEditor);
  },
});
