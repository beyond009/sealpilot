// Strings of exchange.binance's browser part. `slot.accounts.exchange.fields` is the name in the Accounts page's
// exchange picker; the other keys match the app's old ones, so the text is unchanged.
import type { I18nBundles } from "@sealpilot/plugin-client";

export const strings: I18nBundles = {
  en: {
    "slot.accounts.exchange.fields": "Binance",
    keyHow: "Binance: API Management → Create API → leave only \"Enable Reading\" ticked. Bind it to this server's IP. Binance refuses US servers.",
    fullHistory: "Download full history",
    fullHistoryConfirm: "Binance prepares history files a year at a time and allows only a few such requests per month (website exports count too). SealPilot asks once per year until a year has no trades. Start?",
    historyRunning: "Downloading history…",
    importFiles: "Import files",
    importHint: "Binance history files (.zip or .csv) from a history download or the website export.",
    imported: "Imported {f} new fills and {i} funding entries.",
  },
  zh: {
    "slot.accounts.exchange.fields": "Binance",
    keyHow: "币安：API 管理 → 创建 API → 只保留「允许读取」。绑定这台服务器的 IP。币安拒绝美国的服务器。",
    fullHistory: "下载完整历史",
    fullHistoryConfirm: "币安按年生成历史文件，每月只允许申请几次（网页导出也算在内）。SealPilot 每年只申请一次，直到某一年没有交易为止。开始吗？",
    historyRunning: "正在下载历史…",
    importFiles: "导入文件",
    importHint: "币安历史文件（.zip 或 .csv），来自历史下载或网页导出。",
    imported: "导入了 {f} 条新成交和 {i} 条资金费。",
  },
};
