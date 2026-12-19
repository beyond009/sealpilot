// The demo build's stand-in for rules.custom (its card calls the app's /custom-rules routes, which the demo answers).
import type { PluginDemo } from "../../../web/src/demo/plugins";

const demo: PluginDemo = {
  route(key) {
    if (key === "POST /rpc/rules") return [{ id: 1, name: "No new trades on weekends" }];
    return undefined;
  },
};

export default demo;
