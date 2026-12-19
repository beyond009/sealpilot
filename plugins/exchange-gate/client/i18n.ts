// Strings of exchange.gate's browser part. `slot.accounts.exchange.fields` is the name in the Accounts page's
// exchange picker; the other keys match the app's old ones, so the text is unchanged.
import type { I18nBundles } from "@sealpilot/plugin-client";

export const strings: I18nBundles = {
  en: {
    "slot.accounts.exchange.fields": "Gate",
    keyHow: "Gate: API Management → Create API Key → set every permission to read-only, including \"Account\" (SealPilot checks the key through it). USDT perpetuals are read.",
  },
  zh: {
    "slot.accounts.exchange.fields": "Gate",
    keyHow: "Gate：API 管理 → 创建 API Key → 每项权限都选只读，包括「账户」（SealPilot 用它确认 Key 是只读的）。读取 U 本位永续合约。",
  },
};
