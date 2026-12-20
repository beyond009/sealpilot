// Browser part of export.reports: the reports page (slot nav.page, key "reports"), listed in the sidebar's plugin
// group. Trade and fill exports with filters, the yearly per-coin summary and the printable yearly review; all
// made by the server (/api/p/export.reports/...).
import { definePlugin } from "@sealpilot/plugin-client";
import { CSS } from "./css";
import { strings } from "./i18n";
import { Reports } from "./Reports";

export default definePlugin({
  id: "export.reports",
  i18n: strings,
  apply(ctx) {
    ctx.effect(
      () => {
        const el = document.createElement("style");
        el.dataset.plugin = "export.reports";
        el.textContent = CSS;
        document.head.appendChild(el);
        return el;
      },
      (el) => el.remove(),
    );
    ctx.slots.register({ name: "nav.page", key: "reports", order: 41 }, Reports);
  },
});
