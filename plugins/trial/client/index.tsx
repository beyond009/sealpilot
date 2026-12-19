// Browser part of sealpilot.trial: the trial page (slot nav.page, key "trial"). The app's sidebar keeps the page
// in its "review" group and opens it at #trial; with the plugin off the entry and the page are gone (the data
// stays in trial_periods).
import { definePlugin } from "@sealpilot/plugin-client";
import { CSS } from "./css";
import { strings } from "./i18n";
import { Trial } from "./Trial";

export default definePlugin({
  id: "sealpilot.trial",
  i18n: strings,
  apply(ctx) {
    ctx.effect(
      () => {
        const el = document.createElement("style");
        el.dataset.plugin = "sealpilot.trial";
        el.textContent = CSS;
        document.head.appendChild(el);
        return el;
      },
      (el) => el.remove(),
    );
    ctx.slots.register({ name: "nav.page", key: "trial", order: 10 }, Trial);
  },
});
