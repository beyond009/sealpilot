// The demo build's stand-in for ai.weekly's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { askAnswer } from "../../ai-all/client/demo-kit";

const demo: PluginDemo = {
  feature: "weekly_review",
  route(key) {
    return key === "POST /weekly" ? { title: "Week in review (demo)", text: askAnswer("week"), delivered: 0 } : undefined;
  },
};

export default demo;
