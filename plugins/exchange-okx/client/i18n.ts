// Strings of exchange.okx's browser part. `slot.accounts.exchange.fields` is the name in the Accounts page's
// exchange picker; the other keys match the app's old ones, so the text is unchanged.
import type { I18nBundles } from "@sealpilot/plugin-client";

export const strings: I18nBundles = {
  en: {
    "slot.accounts.exchange.fields": "OKX",
    keyHow: "OKX: API → Create API key → permission \"Read\" only, with a passphrase. Bind it to this server's IP.",
  },
  zh: {
    "slot.accounts.exchange.fields": "OKX",
    keyHow: "OKX：API → 创建 API Key → 权限只勾「读取」，设置口令。绑定这台服务器的 IP。",
  },
};
