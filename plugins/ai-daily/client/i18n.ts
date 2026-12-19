// Strings of this plugin's browser part (definePlugin i18n). The keys match the app's old ones, so the text is
// unchanged; "slot.<slot>.<key>" names a contribution where the host shows a label (an AI page tab).
import type { I18nBundles } from "@sealpilot/plugin-client";

export const strings: I18nBundles = {
  en: {
    aiAutoSaved: "Saved",
    aiCopied: "Copied",
    aiCopy: "Copy",
    aiF_daily_note: "AI note in the daily report",
    aiF_daily_note_desc: "Adds 2–3 sentences on the day to the daily report (one request a day).",
    aiOpenSettings: "Open AI settings",
  },
  zh: {
    aiAutoSaved: "已保存",
    aiCopied: "已复制",
    aiCopy: "复制",
    aiF_daily_note: "日报 AI 点评",
    aiF_daily_note_desc: "在每日报告末尾加 2–3 句当天点评（每天一次请求）。",
    aiOpenSettings: "打开 AI 设置",
  },
};
