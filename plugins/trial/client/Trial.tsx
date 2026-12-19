// The trial page (slot nav.page, key "trial"): the running period's scorecard, its settings and past periods.
// Moved from web/src/Trial.tsx with the same look; the data comes from this plugin's routes
// (/api/p/sealpilot.trial/trial...). Other plugins add sections through the trial.section slot
// (sealpilot.bench: the random-entry comparison).
import { ErrorState, Loading, SkeletonCard, SkeletonText } from "@sealpilot/ui";
import { useHostEnv } from "@sealpilot/plugin-client";
import { Slot } from "@sealpilot/plugin-client/host";
import { Fragment, Suspense, lazy, useCallback, useEffect, useState } from "react";
import { api, errorText, type Account, type RuleSettings, type TripRow } from "../../../web/src/api";
import { dateTime, money, num, pct, shortDate, tone } from "../../../web/src/format";
import { LangContext } from "../../../web/src/i18n";
import { rich } from "../../../web/src/rich";
import { FlagGlyph, RuleFlag } from "../../../web/src/RuleFlag";
import { TEXT } from "./i18n";

const TradeChart = lazy(() => import("../../../web/src/TradeChart").then((m) => ({ default: m.TradeChart })));
const BASE = "/p/sealpilot.trial";

/** What other plugins get in the trial.section slot. */
export type TrialSectionProps = { trial: TrialInfo; card: Scorecard; trips: TripRow[] };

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

export function Trial({ accounts: given }: { accounts?: Account[] }) {
  const { lang } = useHostEnv();
  const T = TEXT[lang];
  const [fetched, setFetched] = useState<Account[]>([]);
  useEffect(() => {
    if (!given) api<Account[]>("GET", "/accounts").then(setFetched, () => setFetched([]));
  }, [given]);
  const accounts = given ?? fetched;
  const [data, setData] = useState<Overview | null>(null);
  const [viewing, setViewing] = useState<Full | null>(null);
  const [err, setErr] = useState("");
  const load = useCallback(() => api<Overview>("GET", `${BASE}/trial`).then(setData, (e) => setErr(errorText(e))), []);
  useEffect(() => void load(), [load]);

  if (!data)
    return err ? (
      <ErrorState title={lang === "zh" ? "验证期没有加载出来" : "The trial didn't load"} detail={err} onRetry={load} retryLabel={lang === "zh" ? "重试" : "Try again"} />
    ) : (
      <Loading label={lang === "zh" ? "正在加载验证期…" : "Loading the trial…"} className="trial log">
        <h1>
          <SkeletonText lines={2} widths={["86%", "48%"]} />
        </h1>
        <SkeletonCard lines={3} />
        <SkeletonCard lines={2} block={120} />
      </Loading>
    );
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
  const openPast = (id: number) => api<Full>("GET", `${BASE}/trial/${id}`).then(setViewing, (e) => setErr(errorText(e)));
  const removePast = async (id: number) => {
    if (!confirm(T.confirmRemove)) return;
    await api("DELETE", `${BASE}/trial/${id}`).catch((e) => setErr(errorText(e)));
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
      <div className="card table-card">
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
                      <td className="trial-name">
                        {m.kind === "execution" && m.status === "missed" ? (
                          <button className="link trial-pick" onClick={() => pick(m.id)} title={T.pickHint}>
                            {metricName(T, m.id, s)}
                          </button>
                        ) : (
                          metricName(T, m.id, s)
                        )}
                      </td>
                      <td className="r trial-now" data-label={T.now}>
                        {metricValue(T, m, card)}
                      </td>
                      <td className="r muted trial-line" data-label={T.line}>
                        {metricLine(m)}
                      </td>
                      <td className="trial-status">
                        <StatusCell T={T} m={m} s={s} />
                      </td>
                    </tr>
                  ))}
              </Fragment>
            ))}
          </tbody>
        </table>
        {card.no_fill_details > 0 && <p className="muted small trial-note">{fill(T.noFacts, { n: card.no_fill_details })}</p>}
        <Slot name="trial.section" className="trial-sections" props={{ trial: full.trial, card, trips: full.trips } satisfies TrialSectionProps} />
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
                        <LangContext.Provider value={{ lang: lang(T), setLang: () => {} }}>
                          <TradeChart trip={row} />
                        </LangContext.Provider>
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
      if (initial) await api("PUT", `${BASE}/trial/${initial.id}`, body);
      else await api("POST", `${BASE}/trial`, body);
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
    await api("POST", `${BASE}/trial/${initial.id}/end`).catch((e) => setMsg({ ok: false, text: errorText(e) }));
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
