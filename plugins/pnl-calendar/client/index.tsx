// Browser part of sealpilot.pnl-calendar: registers the standalone Review page (#calendar, slot nav.page)
// and the full-width Dashboard section (slot dashboard.card).
import { definePlugin } from "@sealpilot/plugin-client";
import { CalendarCard, CalendarPage, REFRESH_EVENT } from "./Calendar";
import { CSS } from "./css";
import { strings } from "./i18n";

export default definePlugin({
  id: "sealpilot.pnl-calendar",
  i18n: strings,
  apply(ctx) {
    ctx.effect(
      () => {
        const el = document.createElement("style");
        el.dataset.plugin = "sealpilot.pnl-calendar";
        el.textContent = CSS;
        document.head.appendChild(el);
        return el;
      },
      (el) => el.remove(),
    );
    ctx.slots.register({ name: "nav.page", key: "calendar", order: 15 }, CalendarPage);
    ctx.slots.register({ name: "dashboard.card", key: "pnl_calendar", order: 20 }, CalendarCard);
    ctx.on("trade.closed", () => {
      window.dispatchEvent(new Event(REFRESH_EVENT));
    });
  },
});
