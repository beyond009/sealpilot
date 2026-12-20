// Strings of exchange.kraken's browser part. `slot.accounts.exchange.fields` is the name in the Accounts page's
// exchange picker.
import type { I18nBundles } from "@sealpilot/plugin-client";

export const strings: I18nBundles = {
  en: {
    "slot.accounts.exchange.fields": "Kraken",
    apiKey: "Public key",
    apiSecret: "Private key",
    keyHow:
      "Kraken Futures (futures.kraken.com): Settings → Create Key → General API \"Read Only\", Withdrawal API \"No Access\", and allow this server's IP. A key from the Kraken spot site does not work here. Perpetual (PF_) and fixed-maturity (FF_) futures are read.",
  },
  zh: {
    "slot.accounts.exchange.fields": "Kraken",
    apiKey: "Public Key",
    apiSecret: "Private Key",
    keyHow:
      "Kraken 合约（futures.kraken.com）：Settings → Create Key → General API 选「Read Only」，Withdrawal API 选「No Access」，并把这台服务器的 IP 加进白名单。Kraken 现货网站上创建的 Key 在这里不能用。读取永续（PF_）和交割（FF_）合约。",
  },
};
