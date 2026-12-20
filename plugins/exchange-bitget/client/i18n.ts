// Strings of exchange.bitget's browser part. `slot.accounts.exchange.fields` is the name in the Accounts page's
// exchange picker; `keyHow` is the hint under the key fields.
import type { I18nBundles } from "@sealpilot/plugin-client";

export const strings: I18nBundles = {
  en: {
    "slot.accounts.exchange.fields": "Bitget",
    keyHow:
      "Bitget: API Management → Create API key → System-generated → set a passphrase → permissions \"Read-only\" (no trading, no withdrawal) → bind this server's IP. Classic and unified accounts both work; USDT-M perpetuals are read.",
  },
  zh: {
    "slot.accounts.exchange.fields": "Bitget",
    keyHow:
      "Bitget：API 管理 → 创建 API Key → 系统生成 → 设置口令（Passphrase）→ 权限选「只读」（不开交易、不开提现）→ 绑定这台服务器的 IP。经典账户和统一账户都可以；读取 U 本位永续合约。",
  },
};
