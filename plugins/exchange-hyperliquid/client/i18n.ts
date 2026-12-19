// Strings of exchange.hyperliquid's browser part. `slot.accounts.exchange.fields` is the name in the Accounts page's
// exchange picker; the other keys match the app's old ones, so the text is unchanged.
import type { I18nBundles } from "@sealpilot/plugin-client";

export const strings: I18nBundles = {
  en: {
    "slot.accounts.exchange.fields": "Hyperliquid",
    keyHow: "Hyperliquid needs only the wallet address: its data is public and SealPilot cannot trade with it. Use the main account's address, not an API wallet's. Hyperliquid keeps your 10,000 most recent fills.",
  },
  zh: {
    "slot.accounts.exchange.fields": "Hyperliquid",
    keyHow: "Hyperliquid 只需要钱包地址：数据是公开的，SealPilot 无法用它交易。填主账户地址，不是 API 钱包地址。Hyperliquid 只保留最近 10,000 笔成交。",
  },
};
