// Alert text in the reader's language, from a rule.broken message key and its parameters (rules.core's
// Message: the key is its `type`, the parameters its other fields). The wording is the server's
// (plugins/rules-core/engine/src/msg.rs `render`), so a notification and the Live page say the same thing;
// alertText.test.ts holds both to the server's own test strings.
import type { Lang } from "./i18n";

type P = Record<string, unknown>;
type Pos = { account: string; inst: string; base: string; dir: "long" | "short"; qty: number; entry: number; upl: number };
type TripT = { account: string; inst: string; dir: "long" | "short"; held_ms: number };

const MINUTE = 60_000;
const HOUR = 3_600_000;

/** Rust's `{:.N}`: an exact tie (2.5, 0.125) rounds to even, as Rust does; toFixed would round it up. */
function fixed(v: number, n: number): string {
  const m = 10 ** n;
  const x = v * m;
  // A real tie has a denominator of at most 2^(n+1); 12.345 only looks like one after the multiplication.
  if (Math.abs(x % 1) === 0.5 && Number.isInteger(v * 2 ** (n + 1))) {
    const lo = Math.floor(x);
    return ((lo % 2 === 0 ? lo : lo + 1) / m).toFixed(n);
  }
  return v.toFixed(n);
}

export function usd(v: number): string {
  const sign = v > 0 ? "+" : v < 0 ? "-" : "";
  const a = Math.abs(v);
  const s = a >= 100 ? fixed(a, 0) : fixed(a, 2);
  const [int, frac] = s.split(".");
  let grouped = "";
  for (let i = 0; i < int.length; i++) {
    if (i > 0 && (int.length - i) % 3 === 0) grouped += ",";
    grouped += int[i];
  }
  return `${sign}${grouped}${frac !== undefined ? `.${frac}` : ""}`;
}

const plain = (v: number) => usd(v).replace(/^\+/, "");

function num(v: number): string {
  if (Math.abs(v) >= 1000) return fixed(v, 1).replace(/0+$/, "").replace(/\.$/, "");
  return fixed(v, 6).replace(/0+$/, "").replace(/\.$/, "");
}

function dur(ms: number, zh: boolean): string {
  const h = ms / HOUR;
  if (h >= 48) return zh ? `${fixed(h / 24, 1)} 天` : `${fixed(h / 24, 1)} days`;
  if (h >= 1) return zh ? `${fixed(h, 1)} 小时` : `${fixed(h, 1)} h`;
  const m = Math.trunc(ms / MINUTE);
  return zh ? `${m} 分钟` : `${m} min`;
}

const dirText = (d: string, zh: boolean) => (zh ? (d === "long" ? "多" : "空") : d === "long" ? "long" : "short");

function posText(p: Pos, zh: boolean): string {
  const head = `${p.account} ${p.inst} ${dirText(p.dir, zh)} ${num(p.qty)} ${p.base} @ ${num(p.entry)}`;
  return zh ? `${head}，浮盈 ${usd(p.upl)}` : `${head}, unrealized ${usd(p.upl)}`;
}

const tripText = (t: TripT, zh: boolean) => `${t.account} ${t.inst} ${dirText(t.dir, zh)}`;

/** Rust's `{}` of an f64: integers without ".0". */
const f = (v: number) => String(v);

const RISK_ZH: Record<string, string> = { MARGIN_CALL: "追加保证金", SUPPLY_MARGIN: "保证金不足", REDUCE_ONLY: "只能减仓" };

/** The alert as one line in `lang`; null for a key this page does not know (show the stored text then). */
export function alertText(key: string, params: P, lang: Lang | string): string | null {
  const zh = lang === "zh";
  const p = params as never as P & { pos: Pos; trip: TripT };
  const n = (k: string) => Number(p[k] ?? 0);
  const s = (k: string) => String(p[k] ?? "");
  switch (key) {
    case "equity_floor":
      return zh
        ? `🛑 ${s("account")} 权益 $${plain(n("equity"))} 已到下限 $${plain(n("floor"))}，暂停交易并复盘`
        : `🛑 ${s("account")} equity $${plain(n("equity"))} is at the floor $${plain(n("floor"))}: stop trading and review`;
    case "custom":
      return zh ? `${s("rule")}：${s("text")}` : `${s("rule")}: ${s("text")}`;
    case "no_stop": {
      const c = n("covered");
      const what = c === 0 ? (zh ? "没有止损单" : "No stop") : zh ? `止损只覆盖 ${fixed(c * 100, 0)}% 仓位` : `Stops cover only ${fixed(c * 100, 0)}% of the position`;
      return zh ? `⚠️ ${what}：${posText(p.pos, zh)}（已开仓 ${dur(n("age_ms"), zh)}）` : `⚠️ ${what}: ${posText(p.pos, zh)} (open for ${dur(n("age_ms"), zh)})`;
    }
    case "risk_cap":
      return zh
        ? `⚠️ 止损处亏损 ${usd(-n("loss"))}，超过单笔上限 ${plain(n("limit"))}：${posText(p.pos, zh)}。减仓或把止损挪近`
        : `⚠️ Loss at the stop is ${usd(-n("loss"))}, above the per-trade limit of ${plain(n("limit"))}: ${posText(p.pos, zh)}. Cut the size or move the stop closer`;
    case "add_loser": {
      const x = p.pos;
      return zh
        ? `⚠️ 浮亏时加仓：${x.account} ${x.inst} ${dirText(x.dir, zh)} 从 ${num(n("from"))} 加到 ${num(n("to"))} ${x.base}，加仓前浮盈 ${usd(n("upl_before"))}`
        : `⚠️ Added to a loser: ${x.account} ${x.inst} ${dirText(x.dir, zh)} from ${num(n("from"))} to ${num(n("to"))} ${x.base}, unrealized before ${usd(n("upl_before"))}`;
    }
    case "long_hold":
      return zh
        ? `⏰ 持仓已满 ${dur(n("age_ms"), zh)}（上限 ${f(n("limit_h"))} 小时）：${posText(p.pos, zh)}`
        : `⏰ Held for ${dur(n("age_ms"), zh)} (limit ${f(n("limit_h"))} h): ${posText(p.pos, zh)}`;
    case "crowded": {
      const x = p.pos;
      const others = ((p.others as string[]) ?? []).join(", ");
      return zh
        ? `⚠️ 同方向已有 ${n("count")} 个${dirText(x.dir, zh)}单（上限 ${n("limit")}）：新开 ${x.account} ${x.inst}。现有：${others}`
        : `⚠️ ${n("count")} ${dirText(x.dir, zh)} positions open (limit ${n("limit")}): new ${x.account} ${x.inst}. Already open: ${others}`;
    }
    case "off_list": {
      const x = p.pos;
      return zh ? `ℹ️ 不在你的品种列表里：${x.account} ${x.inst} ${dirText(x.dir, zh)}` : `ℹ️ Not on your instrument list: ${x.account} ${x.inst} ${dirText(x.dir, zh)}`;
    }
    case "after_daily_limit": {
      const x = p.pos;
      return zh
        ? `🛑 今天已到单日亏损上限，又开了新仓：${x.account} ${x.inst} ${dirText(x.dir, zh)}`
        : `🛑 Today's loss limit was reached and a new position opened: ${x.account} ${x.inst} ${dirText(x.dir, zh)}`;
    }
    case "win_rush": {
      const x = p.pos;
      const bigger = n("size") > n("win_size") * 1.05;
      if (zh) {
        const extra = bigger ? `，仓位 ${plain(n("size"))} 比上一笔 ${plain(n("win_size"))} 更大` : "";
        return `⚠️ 盈利平仓后 ${dur(n("after_ms"), zh)} 就开新仓：${x.account} ${x.inst} ${dirText(x.dir, zh)}${extra}`;
      }
      const extra = bigger ? `, size ${plain(n("size"))} is bigger than the winner's ${plain(n("win_size"))}` : "";
      return `⚠️ New position ${dur(n("after_ms"), zh)} after a winning trade: ${x.account} ${x.inst} ${dirText(x.dir, zh)}${extra}`;
    }
    case "open_risk":
      return zh
        ? `⚠️ 所有止损合计风险 ${plain(n("total"))}，超过 ${plain(n("cap"))}（${f(n("mult"))} 倍单笔上限）`
        : `⚠️ All stops together risk ${plain(n("total"))}, above ${plain(n("cap"))} (${f(n("mult"))}× the per-trade limit)`;
    case "daily_limit":
      return zh
        ? `🛑 今日已实现 ${usd(n("day_pnl"))}，到了单日亏损上限 ${plain(n("limit"))}：今天停手`
        : `🛑 Realized today: ${usd(n("day_pnl"))}, at the daily loss limit of ${plain(n("limit"))}. Stop for today`;
    case "loss_cap":
      return zh
        ? `⚠️ 单笔亏损 ${usd(n("pnl"))} 超过上限 ${plain(n("limit"))}：${tripText(p.trip, zh)}，持仓 ${dur(p.trip.held_ms, zh)}`
        : `⚠️ Loss of ${usd(n("pnl"))} is above the per-trade limit of ${plain(n("limit"))}: ${tripText(p.trip, zh)}, held ${dur(p.trip.held_ms, zh)}`;
    case "liquidated": {
      const r = p.pnl == null ? "?" : usd(n("pnl"));
      return zh ? `💥 被强平：${tripText(p.trip, zh)}，结果 ${r}，持仓 ${dur(p.trip.held_ms, zh)}` : `💥 Liquidated: ${tripText(p.trip, zh)}, result ${r}, held ${dur(p.trip.held_ms, zh)}`;
    }
    case "liquidation_fill":
      return zh
        ? `💥 强平成交：${s("account")} ${s("inst")} ${s("side") === "buy" ? "买" : "卖"} ${num(n("qty"))} @ ${num(n("px"))}`
        : `💥 Liquidation fill: ${s("account")} ${s("inst")} ${s("side")} ${num(n("qty"))} @ ${num(n("px"))}`;
    case "risk_level":
      return zh ? `🚨 ${s("account")} 账户风险等级：${RISK_ZH[s("level")] ?? "强平中"}` : `🚨 ${s("account")} account risk level: ${s("level")}`;
    case "near_liquidation":
      return zh
        ? `🚨 接近强平：${s("account")} ${s("inst")}，标记价 ${num(n("mark"))}，强平价 ${num(n("liq"))}`
        : `🚨 Near liquidation: ${s("account")} ${s("inst")}, mark ${num(n("mark"))}, liquidation price ${num(n("liq"))}`;
    case "order_update": {
      const status = s("status");
      const st = zh ? ({ new: "挂单", filled: "成交", canceled: "撤单" } as P)[status] ?? status : ({ new: "New order", filled: "Filled", canceled: "Cancelled" } as P)[status] ?? status;
      const side = zh ? ({ buy: "买", sell: "卖" } as P)[s("side")] ?? s("side") : s("side");
      const reduce = p.reduce_only ? (zh ? "（只减仓）" : " (reduce only)") : "";
      const result = status === "filled" && n("pnl") !== 0 ? (zh ? `，盈亏 ${usd(n("pnl"))}` : `, result ${usd(n("pnl"))}`) : "";
      return `${st}${zh ? "：" : ": "}${s("account")} ${s("inst")} ${side} ${num(n("qty"))} @ ${num(n("px"))} ${s("kind")}${reduce}${result}`;
    }
    default:
      return null;
  }
}
