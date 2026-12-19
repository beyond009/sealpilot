import { Fragment, Suspense, lazy, useCallback, useEffect, useState } from "react";
import { api, errorText, type Account, type RuleSettings, type TripRow } from "./api";
import { dateTime, money, num, pct, shortDate, tone } from "./format";
import { useLang } from "./i18n";
import { rich } from "./rich";
import { FlagGlyph, RuleFlag } from "./RuleFlag";
import "./trial.css";

const TradeChart = lazy(() => import("./TradeChart").then((m) => ({ default: m.TradeChart })));

export type TrialSettings = {
  stop_grace_min: number;
  min_profit_factor: number;
  max_taker_share: number;
  min_trades: number;
  equity_floor_usd: number | null;
};

export type TrialInfo = {
  id: number;
  accounts: number[];
  start_ms: number;
  end_ms: number;
  target_trades: number;
  settings: TrialSettings;
  status: "active" | "ended";
  created_at: number;
  ended_at: number | null;
};

type Status = "ok" | "missed" | "insufficient" | "not_measured";
type Metric = { id: string; kind: "execution" | "result"; value: number | null; target: number; sample: number; status: Status };
type Violation = { rule: string; account: number; key: string; inst: string; base: string; dir: "long" | "short"; opened_ms: number; closed_ms: number; net: number; count: number };
type Verdict = { outcome: "pass" | "fail" | "no_edge"; missed: string[] };
export type Scorecard = {
  trades: number;
  target_trades: number;
  start_ms: number;
  end_ms: number;
  now: number;
  finished: boolean;
  ended_by: "trades" | "date" | null;
  net: number;
  wins: number;
  metrics: Metric[];
  violations: Violation[];
  no_fill_details: number;
  verdict: Verdict | null;
  thresholds: Thresholds;
  benchmark: Benchmark;
};
/** The trades against random entries in the same direction, held as long, same fees. */
type Benchmark = {
  trades: number;
  pending: number;
  no_prices: number;
  real_mean: number | null;
  control_mean: number | null;
  beat_share: number | null;
  fee_side: number;
};
/** The rules page's limits the scorecard was worked out with. */
type Thresholds = {
  max_loss_usd: number;
  max_hold_hours: number;
  daily_loss_limit_usd: number;
  cooldown_after_win_min: number;
  tz_offset_min: number;
  tz_name: string | null;
  changed_at: number | null;
};
type Limits = TrialSettings & Thresholds;
type Full = { trial: TrialInfo; card: Scorecard | null; trips: TripRow[] };
type PastRow = { trial: TrialInfo; verdict: Verdict | null; trades: number | null; net: number | null };
type Overview = { active: Full | null; past: PastRow[]; defaults: TrialSettings };

const DAY = 86_400_000;
const PAGE = 30;

const TEXT = {
  en: {
    nav: "Trial",
    none: "No trial period is running.",
    noneSub: "Set a period, trade by your rules, and let the record say whether you kept them and whether they work.",
    headline: "Trade {n} of {target}, {days} left.",
    headlineDone: "Ended after {n} trades.",
    daysLeft: "{n} days",
    dayLeft: "less than a day",
    cover: "Stops in time on {x}.",
    coverNone: "Stop timing is recorded from now on.",
    clean: "No rule broken.",
    broken: "{n} broken rules.",
    pf: "Profit factor {pf}",
    pfShort: "(too few trades)",
    metric: "Measure",
    now: "Now",
    line: "Line",
    status: "Status",
    m_stop_cover: "Full stop within {m} min of opening",
    m_loss_cap: "Net loss over {x} on a trade",
    m_long_hold: "Held over {h} h",
    m_add_loser: "Added to a loser",
    m_daily_limit: "Opened after the day lost {x}",
    m_win_rush: "Larger position within {m} min after a win",
    m_profit_factor: "Profit factor after costs",
    m_random_entry: "Better than random entries, per trade",
    benchNote: "Random entries: {k} trades compared, each with 20 entries at random times within 3 days of it, same direction, held as long, the same {fee} fee per side taken off. Your trades made {real} on average, the random entries {ctrl}; {beat} of your trades did better than their own.",
    benchNone: "Random entries: a trade is compared once prices for 3 days after its open exist; none yet.",
    benchPending: "{n} more wait for those prices.",
    benchNoPrices: "{n} have no OKX market to compare with and are left out.",
    m_taker_share: "Share filled as taker",
    times: "{n}×",
    ok: "On line",
    missed: "Missed",
    insufficient: "Too few trades ({n}/{min})",
    notMeasured: "No data yet",
    noLoss: "no losing trade",
    execution: "Discipline",
    result: "Edge",
    violations: "Broken rules",
    noViolations: "None so far.",
    showAll: "Show all",
    more: "Show {n} more ({left} left)",
    pickHint: "Show only these trades",
    verdict: "Verdict",
    pass: "Passed: rules kept, and they show an edge.",
    fail: "Not passed: {list}.",
    noEdge: "Rules kept, but no edge yet: {list}.",
    setup: "Start a trial period",
    edit: "Settings of this period",
    start: "Start",
    end: "End",
    target: "Trades (whichever comes first)",
    accounts: "Accounts",
    allAccounts: "All accounts",
    fromRules: "From the rules page",
    editOnRules: "Change on the rules page",
    limits: "per-trade loss {x} · longest hold {h} h · daily loss {d} · cooldown after a win {m} min",
    dayCut: "days cut at {tz} midnight",
    rulesChanged: "The rules page's limits or time zone changed on {t}: the whole scorecard is worked out again with the values now set.",
    s_stop_grace_min: "Stop required within (min)",
    s_min_profit_factor: "Profit factor needed",
    s_max_taker_share: "Largest taker share (%)",
    s_min_trades: "Trades before judging the profit factor",
    s_equity_floor_usd: "Equity floor (USD, empty = no alert)",
    begin: "Start the period",
    save: "Save",
    saved: "Saved. The scorecard is recomputed.",
    endNow: "End now",
    confirmEnd: "End this trial period now and keep its scorecard?",
    past: "Past periods",
    open: "Open",
    remove: "Delete",
    confirmRemove: "Delete this past period?",
    back: "Back",
    noFacts: "{n} trades have no fill details: adds and taker share leave them out.",
    onlyNew: "Only positions opened on or after the start count.",
    outcome_pass: "Passed",
    outcome_fail: "Not passed",
    outcome_no_edge: "Rules kept, no edge",
  },
  zh: {
    nav: "验证期",
    none: "没有进行中的验证期。",
    noneSub: "设一段时间，按规则交易，到期让记录说话：规则执行到没有，执行了有没有优势。",
    headline: "第 {n}/{target} 笔，还剩 {days}。",
    headlineDone: "已结束，共 {n} 笔。",
    daysLeft: "{n} 天",
    dayLeft: "不到一天",
    cover: "止损按时挂好 {x}。",
    coverNone: "止损时间从现在开始实时记录。",
    clean: "没有违规。",
    broken: "违规 {n} 次。",
    pf: "盈利因子 {pf}",
    pfShort: "（样本不足）",
    metric: "指标",
    now: "当前",
    line: "达标线",
    status: "状态",
    m_stop_cover: "开仓 {m} 分钟内挂好全仓止损",
    m_loss_cap: "单笔净亏损超过 {x}",
    m_long_hold: "持仓超过 {h} 小时",
    m_add_loser: "浮亏加仓",
    m_daily_limit: "当天亏到 {x} 后仍开仓",
    m_win_rush: "盈利后 {m} 分钟内开更大的仓",
    m_profit_factor: "扣费后盈利因子",
    m_random_entry: "每笔比随机入场多赚",
    benchNote: "随机入场对照：已比较 {k} 笔。每笔在开仓前后 3 天内随机挑 20 个时间入场，方向和持仓时长与原交易相同，并扣掉同样的手续费（每边 {fee}）。你的交易平均每笔 {real}，随机入场平均 {ctrl}；{beat} 的交易好于各自的随机入场。",
    benchNone: "随机入场对照：每笔交易要等开仓 3 天后有了价格才能比较，目前还没有。",
    benchPending: "还有 {n} 笔在等这些价格。",
    benchNoPrices: "{n} 笔在 OKX 没有对应合约，不参与比较。",
    m_taker_share: "吃单成交占比",
    times: "{n} 次",
    ok: "达标",
    missed: "未达标",
    insufficient: "样本不足（{n}/{min}）",
    notMeasured: "暂无数据",
    noLoss: "没有亏损交易",
    execution: "执行",
    result: "结果",
    violations: "违规记录",
    noViolations: "目前没有。",
    showAll: "显示全部",
    more: "再显示 {n} 笔（还有 {left} 笔）",
    pickHint: "只看这一项的交易",
    verdict: "结论",
    pass: "通过：规则执行到位，而且有优势。",
    fail: "未通过：{list}。",
    noEdge: "规则执行到位，但尚无优势：{list}。",
    setup: "开始一个验证期",
    edit: "本期设置",
    start: "开始日期",
    end: "结束日期",
    target: "目标笔数（先到者结束）",
    accounts: "统计的账户",
    allAccounts: "全部账户",
    fromRules: "取自规则页",
    editOnRules: "在规则页修改",
    limits: "单笔净亏损上限 {x} · 最长持仓 {h} 小时 · 单日亏损上限 {d} · 盈利后冷却 {m} 分钟",
    dayCut: "单日按 {tz} 切分",
    rulesChanged: "规则页的阈值或时区在 {t} 改过，整张记分卡已按现在的值重新计算。",
    s_stop_grace_min: "开仓后多久内必须挂止损（分钟）",
    s_min_profit_factor: "盈利因子达标线",
    s_max_taker_share: "吃单占比上限（%）",
    s_min_trades: "至少多少笔才判断盈利因子",
    s_equity_floor_usd: "账户权益下限（USD，留空 = 不提醒）",
    begin: "开始验证期",
    save: "保存",
    saved: "已保存，记分卡已按新设置重算。",
    endNow: "提前结束",
    confirmEnd: "现在结束这个验证期，并保留记分卡？",
    past: "历史验证期",
    open: "查看",
    remove: "删除",
    confirmRemove: "删除这个历史验证期？",
    back: "返回",
    noFacts: "有 {n} 笔交易没有成交明细，浮亏加仓和吃单占比不含这些交易。",
    onlyNew: "只统计开始日期之后开的仓。",
    outcome_pass: "通过",
    outcome_fail: "未通过",
    outcome_no_edge: "执行到位，尚无优势",
  },
};

type T = (typeof TEXT)["en"];
const fill = (s: string, v: Record<string, string | number>) => Object.entries(v).reduce((a, [k, x]) => a.split(`{${k}}`).join(String(x)), s);

function metricName(T: T, id: string, s: Limits): string {
  return fill((T as Record<string, string>)[`m_${id}`] ?? id, {
    m: id === "stop_cover" ? s.stop_grace_min : s.cooldown_after_win_min,
    x: id === "daily_limit" ? `$${plain(s.daily_loss_limit_usd)}` : `$${plain(s.max_loss_usd)}`,
    h: s.max_hold_hours,
  });
}

function metricValue(T: T, m: Metric, card: Scorecard): string {
  if (m.id === "stop_cover") return m.value === null ? "—" : `${Math.round(m.value * m.sample)}/${m.sample}`;
  if (m.id === "profit_factor") return card.trades === 0 ? "—" : m.value === null ? T.noLoss : num(m.value, 2);
  if (m.id === "random_entry") return signedPct(m.value);
  if (m.id === "taker_share") return pct(m.value);
  return fill(T.times, { n: m.value ?? 0 });
}

/** +0.42%, −1.10%: a return on the trade's size. */
function signedPct(v: number | null, digits = 2): string {
  if (v === null) return "—";
  const p = (v * 100).toFixed(digits);
  return v > 0 ? `+${p}%` : v < 0 ? `−${p.slice(1)}%` : `${p}%`;
}

function benchText(T: T, b: Benchmark): string {
  const parts = [
    b.trades === 0
      ? T.benchNone
      : fill(T.benchNote, {
          k: b.trades,
          fee: `${(b.fee_side * 100).toFixed(3)}%`,
          real: signedPct(b.real_mean),
          ctrl: signedPct(b.control_mean),
          beat: b.beat_share === null ? "—" : `${Math.round(b.beat_share * 100)}%`,
        }),
  ];
  if (b.pending > 0 && b.trades > 0) parts.push(fill(T.benchPending, { n: b.pending }));
  if (b.no_prices > 0) parts.push(fill(T.benchNoPrices, { n: b.no_prices }));
  return parts.join(" ");
}

function metricLine(m: Metric): string {
  if (m.id === "stop_cover") return "100%";
  if (m.id === "profit_factor") return `≥ ${num(m.target, 2)}`;
  if (m.id === "random_entry") return "> 0";
  if (m.id === "taker_share") return `< ${pct(m.target)}`;
  return "0";
}

/** 300, 1,500, 0.5: no trailing zeros. */
const plain = (x: number) => x.toLocaleString("en-US", { maximumFractionDigits: 2 });

function utcText(o: number): string {
  const sign = o < 0 ? "−" : "+";
  const a = Math.abs(o);
  return `UTC${sign}${Math.floor(a / 60)}${a % 60 ? `:${String(a % 60).padStart(2, "0")}` : ""}`;
}

/** "UTC+8 (Asia/Shanghai)": where the trading day is cut. */
function zoneText(T: T, th: { tz_offset_min: number; tz_name: string | null }): string {
  const u = utcText(th.tz_offset_min);
  if (!th.tz_name) return u;
  return lang(T) === "zh" ? `${u}，${th.tz_name}` : `${u}, ${th.tz_name}`;
}

function limitsText(T: T, th: { max_loss_usd: number; max_hold_hours: number; daily_loss_limit_usd: number; cooldown_after_win_min: number }): string {
  return fill(T.limits, {
    x: `$${plain(th.max_loss_usd)}`,
    h: plain(th.max_hold_hours),
    d: `$${plain(th.daily_loss_limit_usd)}`,
    m: plain(th.cooldown_after_win_min),
  });
}

function StatusCell({ T, m, s }: { T: T; m: Metric; s: TrialSettings }) {
  switch (m.status) {
    case "ok":
      return <span className="ok">{T.ok}</span>;
    case "missed":
      return <RuleFlag>{T.missed}</RuleFlag>;
    case "insufficient":
      return <span className="muted">{fill(T.insufficient, { n: m.sample, min: s.min_trades })}</span>;
    default:
      return <span className="muted">{T.notMeasured}</span>;
  }
}

export function Trial({ accounts }: { accounts: Account[] }) {
  const lang = useLang();
  const T = TEXT[lang];
  const [data, setData] = useState<Overview | null>(null);
  const [viewing, setViewing] = useState<Full | null>(null);
  const [err, setErr] = useState("");
  const load = useCallback(() => api<Overview>("GET", "/trial").then(setData, (e) => setErr(errorText(e))), []);
  useEffect(() => void load(), [load]);

  if (!data) return err ? <p className="error">{err}</p> : null;
  if (viewing) {
    return (
      <div className="trial log">
        <button className="link trial-back" onClick={() => setViewing(null)}>
          ← {T.back}
        </button>
        <Card T={T} full={viewing} accounts={accounts} />
      </div>
    );
  }
  const openPast = (id: number) => api<Full>("GET", `/trial/${id}`).then(setViewing, (e) => setErr(errorText(e)));
  const removePast = async (id: number) => {
    if (!confirm(T.confirmRemove)) return;
    await api("DELETE", `/trial/${id}`).catch((e) => setErr(errorText(e)));
    load();
  };
  return (
    <div className="trial log">
      {err && <p className="error">{err}</p>}
      {data.active ? (
        <>
          <Card T={T} full={data.active} accounts={accounts} />
          <SettingsForm T={T} accounts={accounts} initial={data.active.trial} onDone={load} />
        </>
      ) : (
        <>
          <header className="finding">
            <h1>{T.none}</h1>
            <p className="finding-sub">{T.noneSub}</p>
          </header>
          <SettingsForm T={T} accounts={accounts} defaults={data.defaults} onDone={load} />
        </>
      )}
      {data.past.length > 0 && (
        <div className="card">
          <h3>{T.past}</h3>
          <ul className="trial-past">
            {data.past.map((p) => (
              <li key={p.trial.id}>
                <span>
                  {shortDate(p.trial.start_ms)} – {shortDate(p.trial.end_ms)} · {p.trades ?? 0} / {p.trial.target_trades}
                  {p.net !== null && <span className={tone(p.net)}> · {money(p.net)}</span>}
                </span>
                {p.verdict && (p.verdict.outcome === "fail" ? <RuleFlag>{T.outcome_fail}</RuleFlag> : <span className={p.verdict.outcome === "pass" ? "chip ok" : "chip"}>{T[`outcome_${p.verdict.outcome}`]}</span>)}
                <span className="trial-actions">
                  <button className="link" onClick={() => openPast(p.trial.id)}>
                    {T.open}
                  </button>
                  <button className="link danger" onClick={() => removePast(p.trial.id)}>
                    {T.remove}
                  </button>
                </span>
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}

function Headline({ T, card }: { T: T; card: Scorecard }) {
  const cover = card.metrics.find((m) => m.id === "stop_cover")!;
  const pf = card.metrics.find((m) => m.id === "profit_factor")!;
  const broken = card.violations.filter((v) => v.rule !== "stop_cover").reduce((n, v) => n + v.count, 0) + (cover.status === "missed" ? cover.sample - Math.round((cover.value ?? 0) * cover.sample) : 0);
  const left = card.end_ms - card.now;
  const days = left < DAY ? T.dayLeft : fill(T.daysLeft, { n: Math.ceil(left / DAY) });
  const fig = (x: string | number) => <b className="fig">{x}</b>;
  return (
    <h1>
      {card.finished ? rich(T.headlineDone, { n: fig(card.trades) }) : rich(T.headline, { n: fig(card.trades), target: card.target_trades, days })}{" "}
      {cover.value === null ? T.coverNone : rich(T.cover, { x: fig(`${Math.round(cover.value * cover.sample)}/${cover.sample}`) })}{" "}
      {broken === 0 ? T.clean : rich(T.broken, { n: fig(broken) })}{" "}
      {card.trades > 0 && (
        <>
          {rich(T.pf, { pf: fig(pf.value === null ? "∞" : num(pf.value, 2)) })}
          {pf.status === "insufficient" && T.pfShort}
          {lang(T) === "zh" ? "。" : "."}
        </>
      )}
    </h1>
  );
}

const lang = (T: T) => (T === TEXT.zh ? "zh" : "en");

function Card({ T, full, accounts }: { T: T; full: Full; accounts: Account[] }) {
  const card = full.card;
  const [open, setOpen] = useState<string | null>(null);
  const [filter, setFilter] = useState<string | null>(null);
  const [shown, setShown] = useState(PAGE);
  if (!card) return null;
  const s: Limits = { ...full.trial.settings, ...card.thresholds };
  // One row per trade, newest first, with every rule it broke (or only the chosen one).
  const groupsOf: (Violation & { items: Violation[] })[] = [];
  for (const v of card.violations) {
    if (filter && v.rule !== filter) continue;
    const g = groupsOf.find((x) => x.account === v.account && x.key === v.key);
    if (g) g.items.push(v);
    else groupsOf.push({ ...v, items: [v] });
  }
  const pick = (id: string) => {
    setFilter(filter === id ? null : id);
    setShown(PAGE);
  };
  const label = (id: number) => accounts.find((a) => a.id === id)?.label ?? `#${id}`;
  const listOf = (ids: string[]) => ids.map((id) => metricName(T, id, s)).join(lang(T) === "zh" ? "、" : ", ");
  const groups: ["execution" | "result", string][] = [
    ["execution", T.execution],
    ["result", T.result],
  ];
  return (
    <>
      <header className="finding">
        <Headline T={T} card={card} />
        <p className="finding-sub">
          {shortDate(card.start_ms)} – {shortDate(card.end_ms)} · {full.trial.accounts.length === 0 ? T.allAccounts : full.trial.accounts.map(label).join(", ")} · {T.onlyNew}
        </p>
      </header>
      {card.verdict && (
        <div className={"card trial-verdict " + card.verdict.outcome}>
          <h3>{T.verdict}</h3>
          <p>
            {card.verdict.outcome === "pass" ? T.pass : card.verdict.outcome === "fail" ? (
              <RuleFlag strong>{fill(T.fail, { list: listOf(card.verdict.missed) })}</RuleFlag>
            ) : (
              fill(T.noEdge, { list: listOf(card.verdict.missed) })
            )}
          </p>
        </div>
      )}
      <div className="card table-card scroll-x">
        <table className="trial-metrics">
          <thead>
            <tr>
              <th>{T.metric}</th>
              <th className="r">{T.now}</th>
              <th className="r">{T.line}</th>
              <th>{T.status}</th>
            </tr>
          </thead>
          <tbody>
            {groups.map(([kind, title]) => (
              <Fragment key={kind}>
                <tr className="trial-group">
                  <td colSpan={4}>{title}</td>
                </tr>
                {card.metrics
                  .filter((m) => m.kind === kind)
                  .map((m) => (
                    <tr key={m.id} className={(m.status === "missed" ? "missed" : "") + (filter === m.id ? " picked" : "")}>
                      <td>
                        {m.kind === "execution" && m.status === "missed" ? (
                          <button className="link trial-pick" onClick={() => pick(m.id)} title={T.pickHint}>
                            {metricName(T, m.id, s)}
                          </button>
                        ) : (
                          metricName(T, m.id, s)
                        )}
                      </td>
                      <td className="r">{metricValue(T, m, card)}</td>
                      <td className="r muted">{metricLine(m)}</td>
                      <td>
                        <StatusCell T={T} m={m} s={s} />
                      </td>
                    </tr>
                  ))}
              </Fragment>
            ))}
          </tbody>
        </table>
        {card.no_fill_details > 0 && <p className="muted small trial-note">{fill(T.noFacts, { n: card.no_fill_details })}</p>}
        {(card.trades > 0 || card.benchmark.trades > 0) && <p className="muted small trial-note">{benchText(T, card.benchmark)}</p>}
        <p className="muted small trial-note">
          {T.fromRules}
          {lang(T) === "zh" ? "：" : ": "}
          {limitsText(T, card.thresholds)} · {fill(T.dayCut, { tz: zoneText(T, card.thresholds) })} ·{" "}
          <a href="#rules">{T.editOnRules}</a>
        </p>
        {card.thresholds.changed_at !== null && card.thresholds.changed_at > card.start_ms && (
          <p className="small trial-note trial-changed">{fill(T.rulesChanged, { t: dateTime(card.thresholds.changed_at) })}</p>
        )}
      </div>
      <div className="card">
        <div className="card-head">
          <h3>{filter ? `${T.violations} · ${metricName(T, filter, s)}` : T.violations}</h3>
          {filter && (
            <button className="link" onClick={() => setFilter(null)}>
              {T.showAll}
            </button>
          )}
        </div>
        {groupsOf.length === 0 ? (
          <p className="muted">{T.noViolations}</p>
        ) : (
          <ul className="trial-violations">
            {groupsOf.slice(0, shown).map((g) => {
              const id = `${g.account}|${g.key}`;
              const row = full.trips.find((r) => r.account_id === g.account && r.key === g.key);
              return (
                <li key={id}>
                  <button className="trial-violation" onClick={() => setOpen(open === id ? null : id)} aria-expanded={open === id}>
                    <FlagGlyph size={11} />
                    <span className="trial-v-rule">
                      {g.items.map((v) => metricName(T, v.rule, s) + (v.count > 1 ? ` ×${v.count}` : "")).join(" · ")}
                    </span>
                    <span className="trial-v-trade">
                      {g.base} {g.dir === "long" ? (lang(T) === "zh" ? "多" : "long") : lang(T) === "zh" ? "空" : "short"} · {label(g.account)}
                    </span>
                    <time>{dateTime(g.opened_ms)}</time>
                    <span className={"trial-v-net " + tone(g.net)}>{money(g.net)}</span>
                  </button>
                  {open === id && row && (
                    <div className="trial-chart">
                      <Suspense fallback={null}>
                        <TradeChart trip={row} />
                      </Suspense>
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        )}
        {groupsOf.length > shown && (
          <button className="secondary trial-more" onClick={() => setShown(shown + PAGE)}>
            {fill(T.more, { n: Math.min(PAGE, groupsOf.length - shown), left: groupsOf.length - shown })}
          </button>
        )}
      </div>
    </>
  );
}

const NUMS: (keyof TrialSettings)[] = [
  "stop_grace_min",
  "min_profit_factor",
  "max_taker_share",
  "min_trades",
  "equity_floor_usd",
];
const OPTIONAL: (keyof TrialSettings)[] = ["equity_floor_usd"];

function dayStart(s: string): number {
  const [y, m, d] = s.split("-").map(Number);
  return new Date(y, m - 1, d).getTime();
}

function SettingsForm({
  T,
  accounts,
  initial,
  defaults,
  onDone,
}: {
  T: T;
  accounts: Account[];
  initial?: TrialInfo;
  defaults?: TrialSettings;
  onDone: () => void;
}) {
  const base = initial?.settings ?? defaults!;
  const now = Date.now();
  const [start, setStart] = useState(shortDate(initial?.start_ms ?? now));
  const [end, setEnd] = useState(shortDate(initial ? initial.end_ms - 1 : now + 90 * DAY));
  const [target, setTarget] = useState(String(initial?.target_trades ?? 100));
  const [picked, setPicked] = useState<number[]>(initial?.accounts ?? []);
  const [vals, setVals] = useState<Record<string, string>>(() =>
    Object.fromEntries(NUMS.map((k) => {
      const v = base[k];
      return [k, v === null ? "" : k === "max_taker_share" ? String(Math.round((v as number) * 1000) / 10) : String(v)];
    })),
  );
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [rules, setRules] = useState<RuleSettings | null>(null);
  useEffect(() => {
    api<RuleSettings>("GET", "/settings/rules").then(setRules, () => setRules(null));
  }, []);

  const settings = (): TrialSettings => {
    const n = (k: keyof TrialSettings) => Number(vals[k]);
    return {
      stop_grace_min: n("stop_grace_min"),
      min_profit_factor: n("min_profit_factor"),
      max_taker_share: n("max_taker_share") / 100,
      min_trades: Math.round(n("min_trades")),
      equity_floor_usd: vals.equity_floor_usd.trim() === "" ? null : n("equity_floor_usd"),
    };
  };
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setMsg(null);
    const body = {
      start_ms: dayStart(start),
      end_ms: dayStart(end) + DAY,
      target_trades: Math.round(Number(target)),
      accounts: picked,
      settings: settings(),
    };
    try {
      if (initial) await api("PUT", `/trial/${initial.id}`, body);
      else await api("POST", "/trial", body);
      setMsg({ ok: true, text: T.saved });
      onDone();
    } catch (err) {
      setMsg({ ok: false, text: errorText(err) });
    } finally {
      setBusy(false);
    }
  };
  const endNow = async () => {
    if (!initial || !confirm(T.confirmEnd)) return;
    await api("POST", `/trial/${initial.id}/end`).catch((e) => setMsg({ ok: false, text: errorText(e) }));
    onDone();
  };
  const toggle = (id: number, on: boolean) => setPicked(on ? [...picked, id] : picked.filter((x) => x !== id));
  return (
    <form className="card trial-form" onSubmit={submit}>
      <h3>{initial ? T.edit : T.setup}</h3>
      <div className="grid">
        <label>
          {T.start}
          <input type="date" value={start} onChange={(e) => setStart(e.target.value)} required />
        </label>
        <label>
          {T.end}
          <input type="date" value={end} onChange={(e) => setEnd(e.target.value)} required />
        </label>
        <label>
          {T.target}
          <input type="number" min="1" step="1" value={target} onChange={(e) => setTarget(e.target.value)} required />
        </label>
      </div>
      <fieldset className="trial-accounts">
        <legend>{T.accounts}</legend>
        <label className="check">
          <input type="checkbox" checked={picked.length === 0} onChange={(e) => e.target.checked && setPicked([])} />
          {T.allAccounts}
        </label>
        {accounts.map((a) => (
          <label key={a.id} className="check">
            <input type="checkbox" checked={picked.includes(a.id)} onChange={(e) => toggle(a.id, e.target.checked)} />
            {a.label}
          </label>
        ))}
      </fieldset>
      {rules && (
        <div className="trial-rules">
          <span className="muted">{T.fromRules}</span>
          <span>
            {limitsText(T, rules)} · {fill(T.dayCut, { tz: zoneText(T, rules) })}
          </span>
          <a href="#rules">{T.editOnRules}</a>
        </div>
      )}
      <div className="grid">
        {NUMS.map((k) => (
          <label key={k}>
            {(T as Record<string, string>)[`s_${k}`]}
            <input
              type="number"
              step="any"
              min="0"
              value={vals[k]}
              required={!OPTIONAL.includes(k)}
              onChange={(e) => setVals({ ...vals, [k]: e.target.value })}
            />
          </label>
        ))}
      </div>
      <div className="trial-bar">
        {msg ? <span className={msg.ok ? "ok" : "error"}>{msg.text}</span> : <span />}
        <span className="trial-actions">
          {initial && (
            <button type="button" className="secondary" onClick={endNow}>
              {T.endNow}
            </button>
          )}
          <button disabled={busy}>{initial ? T.save : T.begin}</button>
        </span>
      </div>
    </form>
  );
}
