// Strings of exchange.tastytrade's browser part. `slot.accounts.exchange.fields` is the name in the Accounts page's
// exchange picker.
import type { I18nBundles } from "@sealpilot/plugin-client";

export const strings: I18nBundles = {
  en: {
    "slot.accounts.exchange.fields": "tastytrade",
    apiKey: "Account number",
    apiSecret: "Client secret",
    passphrase: "Refresh token",
    keyHow:
      "US stocks and ETFs. On my.tastytrade.com: Manage → My Profile → API → OAuth Applications → New OAuth client, tick only the \"read\" scope and copy the client secret; then Manage → Create Grant and copy the refresh token. A client that can trade is refused. Sandbox credentials work too. Options and futures are not read yet.",
  },
  zh: {
    "slot.accounts.exchange.fields": "tastytrade",
    apiKey: "账户号码",
    apiSecret: "Client Secret",
    passphrase: "Refresh Token",
    keyHow:
      "美股与 ETF。在 my.tastytrade.com：Manage → My Profile → API → OAuth Applications → New OAuth client，只勾选「read」权限范围并复制 Client Secret；再到 Manage → Create Grant 复制 Refresh Token。能交易的应用会被拒绝。也可以使用模拟环境（sandbox）的凭证。暂不读取期权和期货。",
  },
};
