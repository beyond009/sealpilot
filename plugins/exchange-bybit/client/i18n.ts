// Strings of exchange.bybit's browser part. `slot.accounts.exchange.fields` is the name in the Accounts page's
// exchange picker; the other keys match the app's old ones, so the text is unchanged.
import type { I18nBundles } from "@sealpilot/plugin-client";

export const strings: I18nBundles = {
  en: {
    "slot.accounts.exchange.fields": "Bybit",
    keyHow: "Bybit: API → Create New Key → System-generated → \"Read-Only\". Unified trading accounts only. Bybit refuses servers in the US and mainland China.",
  },
  zh: {
    "slot.accounts.exchange.fields": "Bybit",
    keyHow: "Bybit：API → 新建密钥 → 系统生成 → 选「只读」。只支持统一交易账户。Bybit 拒绝美国和中国大陆的服务器。",
  },
};
