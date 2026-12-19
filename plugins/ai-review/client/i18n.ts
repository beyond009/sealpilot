// Strings of this plugin's browser part (definePlugin i18n). The keys match the app's old ones, so the text is
// unchanged; "slot.<slot>.<key>" names a contribution where the host shows a label (an AI page tab).
import type { I18nBundles } from "@sealpilot/plugin-client";

export const strings: I18nBundles = {
  en: {
    aiAutoSaved: "Saved",
    aiCopied: "Copied",
    aiCopy: "Copy",
    aiF_trade_review: "Trade review",
    aiF_trade_review_desc: "On the Trades page, open a trade and have it reviewed: what happened, rules, what to improve.",
    aiOpenSettings: "Open AI settings",
    aiReview: "AI review",
    aiReviewAgain: "Review again",
    aiReviewHint: "The AI reads this trade's fills, the rules it broke and your history with the same instrument.",
    aiReviewWrite: "Review this trade",
    aiWriting: "Writing…",
  },
  zh: {
    aiAutoSaved: "已保存",
    aiCopied: "已复制",
    aiCopy: "复制",
    aiF_trade_review: "单笔交易复盘",
    aiF_trade_review_desc: "在交易页点开一笔交易生成复盘：过程、违规、可以改进的地方。",
    aiOpenSettings: "打开 AI 设置",
    aiReview: "AI 复盘",
    aiReviewAgain: "重新复盘",
    aiReviewHint: "AI 会读取这笔交易的成交记录、触发的规则，以及你在同一品种上的历史。",
    aiReviewWrite: "复盘这笔交易",
    aiWriting: "正在写……",
  },
};
