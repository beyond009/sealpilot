// Browser part of rules.custom: the "Custom rules" card on the Rules page (slot settings.section, key "custom"),
// where the owner writes, tests and switches the JavaScript rules the plugin runs on every check. Its styles are
// the app's (web/src/customrules.css).
import { definePlugin } from "@sealpilot/plugin-client";
import { CustomRules } from "./CustomRules";

export default definePlugin({
  id: "rules.custom",
  apply(ctx) {
    ctx.slots.register({ name: "settings.section", key: "custom", order: 5 }, CustomRules);
  },
});
