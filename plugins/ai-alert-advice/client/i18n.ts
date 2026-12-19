// Strings of this plugin's browser part (definePlugin i18n). The keys match the app's old ones, so the text is
// unchanged; "slot.<slot>.<key>" names a contribution where the host shows a label (an AI page tab).
import type { I18nBundles } from "@sealpilot/plugin-client";

export const strings: I18nBundles = {
  en: {
    aiAlertLimit: "Advice per hour at most",
    aiAutoSaved: "Saved",
    aiCopied: "Copied",
    aiCopy: "Copy",
    aiF_alert_advice: "Advice with alerts",
    aiF_alert_advice_desc: "After a rule alert, a short follow-up message with advice for that situation. The alert itself is never delayed.",
    aiOpenSettings: "Open AI settings",
  },
  zh: {
    aiAlertLimit: "每小时最多建议条数",
    aiAutoSaved: "已保存",
    aiCopied: "已复制",
    aiCopy: "复制",
    aiF_alert_advice: "违规提醒附建议",
    aiF_alert_advice_desc: "规则提醒发出后，再发一条针对当下情况的简短建议。提醒本身不会因此延迟。",
    aiOpenSettings: "打开 AI 设置",
  },
};
