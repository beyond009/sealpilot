// The chat's own words (both chats use them; each plugin's bundle keeps its examples, hints and placeholders).
export const CHAT_TEXT = {
  en: {
    greet: "What do you want to know about your trading?",
    greetCalm: "How are you doing right now?",
    you: "You",
    assistant: "SealPilot",
    send: "Send",
    stop: "Stop",
    stopped: "Stopped. The question is still here.",
    stoppedPartial: "Stopped",
    retry: "Retry",
    regenerate: "Regenerate",
    copy: "Copy",
    copied: "Copied",
    copyCode: "Copy code",
    jump: "Jump to latest",
    newChat: "New chat",
    clearAsk: "Clear this conversation?",
    clear: "Clear",
    cancel: "Cancel",
    thinking: "Looking at your data…",
    answering: "Writing the answer",
    done: "Answer ready",
    looking: "Looking up {s}",
    lookedUp: "Looked up your data {n}×",
    lookingNow: "Looking up your data…",
    found: "{n} found",
    noModel: "No model is connected, so the AI can’t answer yet.",
    noModelFix: "Connect one in the AI settings.",
    openSettings: "Open AI settings",
    failed: "The answer didn’t come through.",
    keys: "Enter to send, Shift + Enter for a new line",
    tooLong: "{n} / {max} characters",
    log: "Conversation",
    truncated: "The answer was cut short.",
  },
  zh: {
    greet: "想了解自己交易的哪一面？",
    greetCalm: "现在感觉怎么样？",
    you: "你",
    assistant: "SealPilot",
    send: "发送",
    stop: "停止",
    stopped: "已停止。问题还在，可以重新发送。",
    stoppedPartial: "已停止",
    retry: "重试",
    regenerate: "重新回答",
    copy: "复制",
    copied: "已复制",
    copyCode: "复制代码",
    jump: "回到最新",
    newChat: "新对话",
    clearAsk: "清空当前对话？",
    clear: "清空",
    cancel: "取消",
    thinking: "正在查看你的数据……",
    answering: "正在写回答",
    done: "回答完成",
    looking: "正在查询：{s}",
    lookedUp: "查询了 {n} 次数据",
    lookingNow: "正在查询你的数据……",
    found: "{n} 条",
    noModel: "还没有连接模型，AI 暂时无法回答。",
    noModelFix: "请在 AI 设置里连接一个模型。",
    openSettings: "打开 AI 设置",
    failed: "这次没有拿到回答。",
    keys: "Enter 发送，Shift + Enter 换行",
    tooLong: "{n} / {max} 字",
    log: "对话",
    truncated: "回答被截断了。",
  },
} as const;

export type ChatKey = keyof (typeof CHAT_TEXT)["en"];

export function chatText(lang: string) {
  const d = lang === "zh" ? CHAT_TEXT.zh : CHAT_TEXT.en;
  return (k: ChatKey, v?: Record<string, string | number>) => {
    let s: string = d[k];
    for (const [n, x] of Object.entries(v ?? {})) s = s.replace(`{${n}}`, String(x));
    return s;
  };
}
