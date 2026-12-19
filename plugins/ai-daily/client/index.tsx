// Browser part of ai.daily: the feature's switch in the AI settings (the note itself goes into the daily report).
import { definePlugin } from "@sealpilot/plugin-client";
import { FeatureRow, type RowProps } from "../../ai-all/client/kit";
import { strings } from "./i18n";

export default definePlugin({
  id: "ai.daily",
  i18n: strings,
  apply(ctx) {
    ctx.slots.register<RowProps>({ name: "settings.section", key: "ai.feature", order: 60 }, (p) => <FeatureRow name="daily_note" {...p} />);
  },
});
