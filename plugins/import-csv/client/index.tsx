// Browser part of import.csv: the import page (slot nav.page, key "import"), listed in the sidebar's plugin
// group. Upload, preview with problems marked, column mapping for unknown layouts, the target account and the
// import history with undo. All reading happens on the server (/api/p/import.csv/...).
import { definePlugin } from "@sealpilot/plugin-client";
import { CSS } from "./css";
import { strings } from "./i18n";
import { ImportPage } from "./Import";

export default definePlugin({
  id: "import.csv",
  i18n: strings,
  apply(ctx) {
    ctx.effect(
      () => {
        const el = document.createElement("style");
        el.dataset.plugin = "import.csv";
        el.textContent = CSS;
        document.head.appendChild(el);
        return el;
      },
      (el) => el.remove(),
    );
    ctx.slots.register({ name: "nav.page", key: "import", order: 40 }, ImportPage);
  },
});
