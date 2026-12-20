// Strings of exchange.coinbase's browser part. `slot.accounts.exchange.fields` is the name in the Accounts page's
// exchange picker.
import type { I18nBundles } from "@sealpilot/plugin-client";

export const strings: I18nBundles = {
  en: {
    "slot.accounts.exchange.fields": "Coinbase",
    apiKey: "API key name",
    apiSecret: "Private key",
    keyPlaceholder: "organizations/…/apiKeys/…",
    keyHow:
      "Coinbase Developer Platform → API keys → Secret API keys → Create API key → under API restrictions tick only \"View\" (not Trade, not Transfer), allow this server's IP, and under Advanced settings choose the ECDSA signature algorithm (Ed25519 keys do not work with Advanced Trade). Paste the key name and the whole private key, BEGIN and END lines included. US futures (perpetual-style included) and USD spot fills are read; international perpetuals are not.",
  },
  zh: {
    "slot.accounts.exchange.fields": "Coinbase",
    apiKey: "API Key 名称",
    apiSecret: "私钥",
    keyPlaceholder: "organizations/…/apiKeys/…",
    keyHow:
      "Coinbase 开发者平台（CDP）→ API keys → Secret API keys → Create API key → 在 API restrictions 里只勾「View」（不要 Trade 和 Transfer），把这台服务器的 IP 加进白名单，在 Advanced settings 里选 ECDSA 签名算法（Ed25519 的 Key 不能用于 Advanced Trade）。填入 Key 名称和完整私钥，包括 BEGIN 和 END 两行。读取美国期货（含永续式期货）和美元现货成交，不读取国际永续合约。",
  },
};
