// Strings of exchange.deribit's browser part. `slot.accounts.exchange.fields` is the name in the Accounts page's
// exchange picker; `keyHow` is the hint under the key fields; Deribit calls the key and secret "Client ID" and
// "Client Secret".
import type { I18nBundles } from "@sealpilot/plugin-client";

export const strings: I18nBundles = {
  en: {
    "slot.accounts.exchange.fields": "Deribit",
    apiKey: "Client ID",
    apiSecret: "Client Secret",
    keyHow:
      "Deribit: Account → API → Add new key → Deribit-generated key → scopes Account \"Read\" and Trade \"Read\", Wallet \"Read\" or none, nothing \"Read + Write\" → IP whitelist: this server's IP. Perpetuals and futures are read in full; options show in Live only.",
  },
  zh: {
    "slot.accounts.exchange.fields": "Deribit",
    apiKey: "Client ID",
    apiSecret: "Client Secret",
    keyHow:
      "Deribit：Account → API → Add new key → 选 Deribit 生成的 Key → 权限 Account 选「Read」、Trade 选「Read」，Wallet 选「Read」或不给，不要任何「Read + Write」→ IP 白名单填这台服务器的 IP。永续和交割合约完整读取；期权只在实时页显示。",
  },
};
