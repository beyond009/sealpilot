// Browser part of sealpilot.price-alerts: registers the standalone Watch page (#price-alerts, slot nav.page).
import { definePlugin } from "@sealpilot/plugin-client";
import { CSS } from "./css";
import { strings } from "./i18n";
import { PriceAlertsPage } from "./PriceAlerts";

export default definePlugin({
  id: "sealpilot.price-alerts",
  i18n: strings,
  apply(ctx) {
    ctx.effect(
      () => {
        const el = document.createElement("style");
        el.dataset.plugin = "sealpilot.price-alerts";
        el.textContent = CSS;
        document.head.appendChild(el);
        return el;
      },
      (el) => el.remove(),
    );
    ctx.slots.register({ name: "nav.page", key: "price-alerts", order: 12 }, PriceAlertsPage);
  },
});
