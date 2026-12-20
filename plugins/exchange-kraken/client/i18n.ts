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
    wsTitle: "WebSocket key (optional; live updates from 1 March 2027)",
    wsHow:
      "Kraken replaces the Futures WebSocket with its Unified WebSocket on 1 March 2027, which only takes a key from kraken.com. Without one, positions are still read every minute. On kraken.com: Settings → API → Create API key, turn on only \"Query Funds\", \"Query Open Orders & Trades\", \"Query Closed Orders & Trades\" and \"WebSocket interface\", and nothing that trades or moves funds. SealPilot checks that it cannot trade or withdraw.",
    wsKey: "WebSocket key: API key",
    wsSecret: "WebSocket key: Private key",
  },
  zh: {
    "slot.accounts.exchange.fields": "Kraken",
    apiKey: "Public Key",
    apiSecret: "Private Key",
    keyHow:
      "Kraken 合约（futures.kraken.com）：Settings → Create Key → General API 选「Read Only」，Withdrawal API 选「No Access」，并把这台服务器的 IP 加进白名单。Kraken 现货网站上创建的 Key 在这里不能用。读取永续（PF_）和交割（FF_）合约。",
    wsTitle: "WebSocket Key（可选；2027 年 3 月 1 日起用于实时推送）",
    wsHow:
      "Kraken 将于 2027 年 3 月 1 日用统一 WebSocket（Unified WebSocket）取代合约 WebSocket，新接口只接受 kraken.com 上创建的 Key。不填也能用：持仓仍每分钟读取一次。在 kraken.com：Settings → API → Create API key，只开启「Query Funds」「Query Open Orders & Trades」「Query Closed Orders & Trades」和「WebSocket interface」，不要开启任何交易或资金划转权限。SealPilot 会检查它不能交易、不能提现。",
    wsKey: "WebSocket Key：API Key",
    wsSecret: "WebSocket Key：Private Key",
  },
};
