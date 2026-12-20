// The demo's monitoring health: the watchdog says all is well, and the pipeline self-test answers with made-up
// stage timings and the demo's channels accepting the [TEST] message (nothing is sent anywhere).
import type { Channel } from "../api";
import type { OpsStatus, SelftestReport } from "../Ops";
import { demoStalled } from "./knobs";

let weekly = false;
let nextMs: number | null = null;
let last: SelftestReport | null = null;

export function opsStatus(): OpsStatus {
  const now = Date.now();
  const knob = typeof window === "undefined" ? null : demoStalled();
  if (knob === "monitor") {
    const ago = now - 7 * 60_000;
    return {
      now_ms: now,
      monitor: { state: "stalled", last_pass_ms: ago, monitor_age_s: 420, accounts: [{ id: 1, last_ok_ms: ago, stream: "up", down_since_ms: null }] },
      streams_down: [],
      selftest: { weekly, next_ms: nextMs, last },
    };
  }
  if (knob === "stream") {
    return {
      now_ms: now,
      monitor: { state: "ok", last_pass_ms: now - 20_000, monitor_age_s: 20, accounts: [{ id: 1, last_ok_ms: now - 20_000, stream: "down", down_since_ms: now - 14 * 60_000 }] },
      streams_down: [1],
      selftest: { weekly, next_ms: nextMs, last },
    };
  }
  return {
    now_ms: now,
    monitor: {
      state: "ok",
      last_pass_ms: now - 23_000,
      monitor_age_s: 23,
      accounts: [
        { id: 1, last_ok_ms: now - 23_000, stream: "up", down_since_ms: null },
        { id: 2, last_ok_ms: now - 23_000, stream: "up", down_since_ms: null },
      ],
    },
    streams_down: [],
    selftest: { weekly, next_ms: nextMs, last },
  };
}

export function setWeekly(on: boolean) {
  if (on && !weekly) nextMs = Date.now() + 7 * 86_400_000;
  if (!on) nextMs = null;
  weekly = on;
  return { weekly, next_ms: nextMs };
}

const pad = (n: number) => String(n).padStart(2, "0");

export function selftest(zh: boolean, channels: Channel[], maxLoss: number): SelftestReport {
  const now = Date.now();
  const p = zh ? "[测试]" : "[TEST]";
  const loss = Math.round(Math.max(maxLoss, 1) * 1.5);
  const d = new Date(now);
  const day = `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
  const tz = -d.getTimezoneOffset();
  const utc = `UTC${tz >= 0 ? "+" : "-"}${pad(Math.floor(Math.abs(tz) / 60))}:${pad(Math.abs(tz) % 60)}`;
  const lines = (l: string[]) => l.map((x) => (x ? `${p} ${x}` : "")).join("\n");
  const message = zh
    ? lines([`⚠️ 亏损 -${loss}.00 超过单笔上限 ${maxLoss.toFixed(2)}：测试账户 TEST-USDT-SWAP 多，持仓 30 分钟`, "这是 SealPilot 提醒链路的自检消息，没有记录任何交易。"])
    : lines([`⚠️ Loss of -${loss}.00 is above the per-trade limit of ${maxLoss.toFixed(2)}: Test account TEST-USDT-SWAP long, held 30 min`, "This is a SealPilot alert pipeline self-test. No trade was recorded."]);
  const report = zh
    ? lines([`📒 ${day} (${utc}) 交易日报`, `今日已实现 -${loss}（测试账户 -${loss}）`, "", `平仓 1 笔，盈利 0 笔，合计 -${loss}；0 笔没有违反规则：`, `测试账户 TEST 多 -${loss}，持仓 30 分钟：亏损超过单笔上限`, "", "今日提醒：平仓亏损超过单笔上限 1 次"])
    : lines([`📒 Trading day ${day} (${utc})`, `Realized today -${loss} (Test account -${loss})`, "", `1 trade closed, 0 won, net -${loss}; 0 without a rule broken:`, `Test account TEST long -${loss}, held 30 min: loss above the per-trade limit`, "", "Alerts today: closed trade lost more than the limit ×1"]);
  const on = channels.filter((c) => c.enabled);
  const ms = [4, 11, 1, 640 + on.length * 85, 2];
  last = {
    ok: on.length > 0,
    trigger: "manual",
    started_ms: now,
    total_ms: ms.reduce((a, b) => a + b, 0) + 3,
    lang: zh ? "zh" : "en",
    stages: [
      { id: "event", ok: true, ms: ms[0], detail: "trade.closed@1 (test) emitted" },
      { id: "engines", ok: true, ms: ms[1], detail: "rules fired: loss_cap" },
      { id: "sink", ok: true, ms: ms[2], detail: "2 line(s), not stored" },
      { id: "notify", ok: on.length > 0, ms: ms[3], detail: on.length ? `${on.length} of ${on.length} accepted` : "no notification channel is on" },
      { id: "report", ok: true, ms: ms[4], detail: "preview only, not sent" },
    ],
    channels: on.map((c) => ({ name: `notify.${c.kind}:${c.id}`, kind: c.kind, label: c.label, ok: true })),
    rules: ["loss_cap"],
    message,
    report,
  };
  return last;
}
