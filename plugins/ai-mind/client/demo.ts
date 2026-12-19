// The demo build's stand-in for ai.mind's backend (gathered by web/src/demo/plugins.ts; never in the app build).
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { demoHealth, HEALTH } from "../../../web/src/demo/data";

let DEMO_CHECKIN: Record<string, unknown> | null = null;

/** Two weeks of made-up check-ins, newest first (a few days skipped), today's on top once saved. */
function demoRecent() {
  const today = Math.floor(Date.now() / 86_400_000);
  const mood = [null, 2, 3, 4, null, 4, 3, 2, 2, null, 3, 4, 5, 4];
  const sleep = [null, 2, 3, 4, null, 5, 3, 2, 1, null, 3, 4, 4, 4];
  const stress = [null, 4, 3, 2, null, 2, 3, 4, 5, null, 3, 2, 1, 2];
  const days = mood.flatMap((m, i) => (m == null ? [] : [{ day: today - i, ts: (today - i) * 86_400_000 + 8 * 3_600_000, mood: m, sleep: sleep[i]!, stress: stress[i]!, tags: [], note: "" }]));
  return DEMO_CHECKIN ? [DEMO_CHECKIN, ...days] : days;
}

/** State of mind: three weeks of made-up check-ins and how those days went. */
function demoMind() {
  const g = (by: string, group: string, days: number, avg: number, tpd: number, brk: number) => ({ by, group, days, avg_net_per_day: avg, trades_per_day: tpd, rule_break_share: brk, enough: days >= 3 });
  return {
    today: DEMO_CHECKIN,
    health_today: HEALTH.on ? demoHealth().days[0] : null,
    recent: demoRecent(),
    insights: {
      checkin_days: 21,
      health_days: 19,
      all_checkin_days: { avg_net_per_day: -12 },
      groups: [
        g("sleep", "poor (1-2)", 6, -186, 7.5, 0.41),
        g("sleep", "good (4-5)", 9, 64, 3.2, 0.12),
        g("stress", "high (4-5)", 5, -142, 6.8, 0.38),
        g("stress", "low (1-2)", 8, 51, 3.0, 0.1),
        g("tag", "revenge", 4, -233, 8.3, 0.52),
        g("tag", "calm", 7, 72, 2.9, 0.08),
        g("sleep_hours", "under 6 h", 5, -201, 7.9, 0.44),
        g("sleep_hours", "7 h or more", 8, 58, 3.1, 0.11),
        g("hrv", "low (below 85% of usual)", 4, -167, 6.5, 0.39),
        g("hrv", "usual", 11, 22, 4.0, 0.17),
      ],
    },
    today_facts: { closed_today: 4, net_today: -212, losing_streak_now: 3 },
    preset_tags: ["fomo", "revenge", "bored", "tired", "overconfident", "anxious", "calm", "focused"],
  };
}

function calmAnswer(q: string) {
  if (/[\u4e00-\u9fff]/.test(q)) {
    return [
      "连亏三笔之后想扳回来，这很正常，几乎每个交易者都会有。先别急着做决定。",
      "",
      "看你自己的记录：打了「想扳回来」的那 4 天，平均每天亏 **233 USD**，一天要做 8 笔，超过一半违规。今天已经亏了 212，正是那种日子的开头。",
      "",
      "现在试试这样：离开屏幕 10 分钟，慢慢呼吸几次。回来后如果还想交易，先在笔记里写下这一笔的理由和止损。写不出来，今天就到这里。",
      "",
      "你现在最想做的是什么？",
      "",
      "_这是演示页的固定回答。_",
    ].join("\n");
  }
  return [
    "Wanting to win it back after three losses is normal; almost every trader feels it. Don't decide anything yet.",
    "",
    "Your own record: on the 4 days you tagged “want to win it back” you lost **233 USD** a day on average, with 8 trades and over half breaking a rule. Today you're already down 212: that's how those days start.",
    "",
    "Try this: step away from the screen for 10 minutes and breathe slowly. If you still want to trade after, write the reason and the stop in a note first. If you can't, call it a day.",
    "",
    "What do you most want to do right now?",
    "",
    "_A canned answer in the demo._",
  ].join("\n");
}


const demo: PluginDemo = {
  feature: "mind",
  route(key, _q, b, env) {
    switch (key) {
      case "GET /mind":
        return demoMind();
      case "GET /health":
        return demoHealth();
      case "POST /health/token":
        HEALTH.on = true;
        return { token: "sph_demo0000000000000000000000000000" };
      case "DELETE /health/token":
        HEALTH.on = false;
        return { ok: true };
      case "PUT /checkin": {
        const c = { ...(b as object), day: Math.floor(Date.now() / 86_400_000), ts: Date.now() } as Record<string, unknown>;
        DEMO_CHECKIN = c;
        return c;
      }
      case "POST /ask/stream": {
        const q = String((b.messages as { content: string }[] | undefined)?.at(-1)?.content ?? "");
        const answer = { text: calmAnswer(q), tools_used: ["my_state", "trade_stats"], usage: { input: 1800, output: 200 }, requests: 3, truncated: false };
        return env.ndjson([{ type: "tool", name: "my_state", args: {} }, { type: "tool", name: "trade_stats", args: { group_by: "day" } }, { type: "answer", answer }]);
      }
    }
    return undefined;
  },
};

export default demo;
