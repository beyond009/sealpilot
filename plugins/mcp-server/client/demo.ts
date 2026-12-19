// The demo build's stand-in for mcp.server's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { PluginDemo } from "../../../web/src/demo/plugins";

const demo: PluginDemo = {
  id: "mcp.server",
  name: { zh: "MCP 连接器", en: "MCP connector" },
  description: { zh: "让外部 AI 代理（Claude 自定义连接器、Grok 等）通过 MCP 只读查看你的交易历史。默认关闭，需要你创建的访问令牌。", en: "Lets outside AI agents (Claude custom connectors, Grok and others) read your trading history over MCP. Off until you turn it on, and only with an access token you create." },
  permissions: [{ permission: "read:trades", risk: "medium" }, { permission: "read:notes", risk: "medium" }, { permission: "read:alerts", risk: "medium" }, { permission: "read:accounts", risk: "medium" }, { permission: "route:hook", risk: "medium" }, { permission: "route:api", risk: "low" }, { permission: "ui:settings.section", risk: "low" }],
  ui: ["settings.section"],
  remote: ["settings", "set_enabled", "new_token", "delete_token"],
  route(key, _q, _b, env) {
    if (key === "POST /rpc/settings") return { enabled: false, token_set: false, token_created_at: null, calls_30_days: 0, last_used_at: null };
    return key.startsWith("POST /rpc/") ? env.refuse() : undefined;
  },
};

export default demo;
