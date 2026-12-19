// The demo build's stand-in for mcp.server's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { PluginDemo } from "../../../web/src/demo/plugins";

const demo: PluginDemo = {
  route(key, _q, _b, env) {
    if (key === "POST /rpc/settings") return { enabled: false, token_set: false, token_created_at: null, calls_30_days: 0, last_used_at: null };
    return key.startsWith("POST /rpc/") ? env.refuse() : undefined;
  },
};

export default demo;
