// PnL calendar UI: shared between the standalone sidebar page (#calendar, slot nav.page)
// and the full-width Dashboard section (slot dashboard.card).
import { useHostEnv } from "@sealpilot/plugin-client";
import { ErrorState, Loading, SkeletonCard, SkeletonText } from "@sealpilot/ui";
import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, errorText, type Account } from "../../../web/src/api";
import { dateTime, holdText, money, pct, price, tone, tzOffset } from "../../../web/src/format";
import { rich } from "../../../web/src/rich";
import { RuleFlag } from "../../../web/src/RuleFlag";
import {
  buildMonthGrid,
  buildYearHeatmap,
  cellTint,
  computeMonthStats,
  computeScale,
  parseYmd,
  shiftMonth,
  tradeHashLink,
  type CalendarData,
  type CalendarTrade,
  type CalendarViewMode,
  type DayCell,
  type DayDetail,
  type PeriodStats,
  type WeekStart,
} from "./calendar-math";
import { fill, TEXT } from "./i18n";

const BASE = "/p/sealpilot.pnl-calendar";
export const REFRESH_EVENT = "sealpilot:pnl-calendar-refresh";

type T = (typeof TEXT)["en"] | (typeof TEXT)["zh"];

const EN_MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const LEGEND_STEPS = [-1, -0.45, 0, 0.45, 1];

function monthLabel(year: number, month: number, lang: "en" | "zh"): string {
  return lang === "zh" ? `${year} 年 ${month} 月` : `${EN_MONTHS[month - 1]} ${year}`;
}

function shortMonthLabel(month: number, lang: "en" | "zh"): string {
  return lang === "zh" ? `${month}月` : EN_MONTHS[month - 1];
}

function weekdayHeaders(T: T, weekStartsOn: WeekStart): string[] {
  return weekStartsOn === "monday"
    ? [T.wdMon, T.wdTue, T.wdWed, T.wdThu, T.wdFri, T.wdSat, T.wdSun]
    : [T.wdSun, T.wdMon, T.wdTue, T.wdWed, T.wdThu, T.wdFri, T.wdSat];
}

function weekdayShortLabels(T: T, weekStartsOn: WeekStart): string[] {
  return weekStartsOn === "monday"
    ? [T.wdShortMon, T.wdShortTue, T.wdShortWed, T.wdShortThu, T.wdShortFri, T.wdShortSat, T.wdShortSun]
    : [T.wdShortSun, T.wdShortMon, T.wdShortTue, T.wdShortWed, T.wdShortThu, T.wdShortFri, T.wdShortSat];
}

function ruleName(T: T, rule: string): string {
  return (T as Record<string, string>)[`h_${rule}`] ?? rule;
}

function PeriodFacts({ T, stats }: { T: T; stats: PeriodStats }) {
  return (
    <dl className="facts cal-facts">
      <div className="fact">
        <dt>{T.kNet}</dt>
        <dd className={tone(stats.net)}>{money(stats.net)}</dd>
      </div>
      <div className="fact">
        <dt>{T.kWinLossDays}</dt>
        <dd>
          <span className="pos">{stats.winDays}</span> / <span className="neg">{stats.lossDays}</span>
        </dd>
      </div>
      <div className="fact">
        <dt>{T.kDayWinRate}</dt>
        <dd>{pct(stats.dayWinRate)}</dd>
      </div>
      <div className="fact">
        <dt>{T.kTrades}</dt>
        <dd>{stats.n}</dd>
      </div>
      <div className="fact">
        <dt>{T.kBestWorst}</dt>
        <dd>
          {stats.bestDay && stats.worstDay ? (
            <>
              <span className={tone(stats.bestDay.net)}>{money(stats.bestDay.net, true)}</span>
              {" / "}
              <span className={tone(stats.worstDay.net)}>{money(stats.worstDay.net, true)}</span>
            </>
          ) : (
            "—"
          )}
        </dd>
      </div>
      {stats.broken > 0 && (
        <div className="fact">
          <dt>{T.kBroken}</dt>
          <dd className="neg">{stats.broken}</dd>
        </div>
      )}
    </dl>
  );
}

function HeatLegend({ T }: { T: T }) {
  return (
    <div className="cal-legend" aria-hidden="true">
      <span>{T.legendLoss}</span>
      {LEGEND_STEPS.map((s) => {
        const bg =
          s === 0
            ? "var(--card-2)"
            : `color-mix(in srgb, var(${s > 0 ? "--pos" : "--neg"}) ${Math.round(Math.abs(s) * 72 + 12)}%, transparent)`;
        return <span key={s} className="cal-legend-swatch" style={{ background: bg }} />;
      })}
      <span>{T.legendProfit}</span>
    </div>
  );
}

function DayDrilldown({
  T,
  lang,
  date,
  detail,
  loading,
  error,
  accounts,
  showJumpMonth,
  onJumpMonth,
  onClose,
}: {
  T: T;
  lang: "en" | "zh";
  date: string;
  detail: DayDetail | null;
  loading: boolean;
  error: string;
  accounts: Account[];
  showJumpMonth: boolean;
  onJumpMonth: () => void;
  onClose: () => void;
}) {
  const accountLabel = (id: number) => accounts.find((a) => a.id === id)?.label ?? "";
  const openTrade = (r: CalendarTrade) => {
    window.location.hash = tradeHashLink(r);
  };
  return (
    <section className="cal-day-panel" aria-label={date}>
      <div className="cal-day-head">
        <div className="cal-day-title">
          <h3>{date}</h3>
          {detail && <span className={`cal-day-net ${tone(detail.summary.net)}`}>{money(detail.summary.net)}</span>}
        </div>
        <div className="cal-day-actions">
          {showJumpMonth && (
            <button type="button" className="link" onClick={onJumpMonth}>
              {T.dayViewMonth}
            </button>
          )}
          <button type="button" className="link" onClick={onClose}>
            {T.dayClose}
          </button>
        </div>
      </div>
      {detail && detail.summary.n > 0 && (
        <div className="cal-day-sub">
          <span>{fill(T.daySummary, { n: detail.summary.n, w: detail.summary.wins, l: detail.summary.losses })}</span>
          <span>{fill(T.dayFees, { fee: money(detail.summary.fee), funding: money(detail.summary.funding) })}</span>
        </div>
      )}
      {error && <p className="error small">{error}</p>}
      {loading && !detail ? (
        <p className="muted small">{T.dayLoading}</p>
      ) : !detail || detail.trades.length === 0 ? (
        <p className="muted small">{T.dayEmpty}</p>
      ) : (
        <div className="scroll-x">
          <table className="reflow">
            <thead>
              <tr>
                <th>{T.colClosed}</th>
                <th>{T.colInst}</th>
                <th>{T.colDir}</th>
                <th className="r">{T.colHold}</th>
                <th className="r">{T.colPx}</th>
                <th className="r">{T.colNet}</th>
                <th>{T.colRule}</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {detail.trades.map((r) => {
                const href = tradeHashLink(r);
                const acc = accountLabel(r.account_id);
                return (
                  <tr
                    key={`${r.account_id}-${r.key}`}
                    className="clickable"
                    onClick={(e) => {
                      if ((e.target as HTMLElement).closest("a")) return;
                      openTrade(r);
                    }}
                  >
                    <td className="nowrap reflow-head" data-label={T.colClosed}>
                      {dateTime(r.closed_ms).slice(11)}
                    </td>
                    <td className="nowrap reflow-head" data-label={T.colInst} title={r.inst}>
                      {r.base} {acc && <span className="muted small">{acc}</span>}
                    </td>
                    <td className="nowrap" data-label={T.colDir}>
                      <span className={`dir-pill dir-${r.dir}`}>{T[r.dir]}</span>
                      {r.leverage ? <span className="muted small"> {r.leverage}×</span> : null}
                    </td>
                    <td className="r nowrap" data-label={T.colHold}>
                      {r.carried ? "≥ " : ""}
                      {holdText(r.closed_ms - r.opened_ms, lang)}
                    </td>
                    <td className="r nowrap" data-label={T.colPx}>
                      {price(r.entry_px)} → {price(r.exit_px)}
                    </td>
                    <td className={`r strong ${tone(r.net)}`} data-label={T.colNet}>
                      {money(r.net)}
                    </td>
                    <td className="flags" data-label={T.colRule}>
                      {r.liquidated && <RuleFlag strong>{T.liquidated}</RuleFlag>}
                      {r.rules
                        .filter((x) => x !== "liquidation")
                        .map((x) => (
                          <RuleFlag key={x}>{ruleName(T, x)}</RuleFlag>
                        ))}
                    </td>
                    <td className="r nowrap">
                      <a className="cal-trade-link" href={href}>
                        {T.openTrade}
                      </a>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}

function PnlCalendar({
  embedded,
  accounts,
  account,
  onAccountChange,
}: {
  embedded: boolean;
  accounts: Account[];
  account: number | null;
  onAccountChange?: (id: number | null) => void;
}) {
  const { lang } = useHostEnv();
  const T = TEXT[lang];

  const [data, setData] = useState<CalendarData | null>(null);
  const [err, setErr] = useState("");
  const [round, setRound] = useState(0);

  const [mode, setMode] = useState<CalendarViewMode | null>(null);
  const [cursor, setCursor] = useState<{ year: number; month: number } | null>(null);
  const [selectedDate, setSelectedDate] = useState<string | null>(null);
  const [hoveredCell, setHoveredCell] = useState<{ date: string; data: DayCell | null } | null>(null);

  const [detail, setDetail] = useState<DayDetail | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailErr, setDetailErr] = useState("");
  const detailReqId = useRef(0);

  const load = useCallback(() => {
    const q = new URLSearchParams({ tz: String(tzOffset()) });
    if (account !== null) q.set("account", String(account));
    setErr("");
    return api<CalendarData>("GET", `${BASE}/calendar?${q.toString()}`).then(
      (res) => {
        setData(res);
        setMode((prev) => prev ?? res.config.default_view);
        setCursor((prev) => {
          if (prev) return prev;
          if (res.max_date) {
            const p = parseYmd(res.max_date);
            return { year: p.year, month: p.month };
          }
          const now = new Date();
          return { year: now.getFullYear(), month: now.getMonth() + 1 };
        });
      },
      (e) => setErr(errorText(e)),
    );
  }, [account]);

  useEffect(() => {
    void load();
  }, [load, round]);

  useEffect(() => {
    const refresh = () => setRound((n) => n + 1);
    window.addEventListener(REFRESH_EVENT, refresh);
    return () => window.removeEventListener(REFRESH_EVENT, refresh);
  }, []);

  // Reset selected day detail when the account filter changes.
  useEffect(() => {
    setSelectedDate(null);
    setDetail(null);
    setDetailErr("");
  }, [account]);

  useEffect(() => {
    if (!selectedDate) {
      setDetail(null);
      setDetailErr("");
      setDetailLoading(false);
      return;
    }
    const reqId = ++detailReqId.current;
    const q = new URLSearchParams({ date: selectedDate, tz: String(tzOffset()) });
    if (account !== null) q.set("account", String(account));
    setDetailLoading(true);
    setDetailErr("");
    api<DayDetail>("GET", `${BASE}/day?${q.toString()}`)
      .then(
        (res) => {
          if (detailReqId.current === reqId) setDetail(res);
        },
        (e) => {
          if (detailReqId.current === reqId) setDetailErr(errorText(e));
        },
      )
      .finally(() => {
        if (detailReqId.current === reqId) setDetailLoading(false);
      });
  }, [selectedDate, account, round]);

  const dayMap = useMemo(() => {
    const m = new Map<string, DayCell>();
    for (const d of data?.days ?? []) m.set(d.date, d);
    return m;
  }, [data]);

  const activeMode: CalendarViewMode = mode ?? data?.config.default_view ?? "month";
  const weekStartsOn: WeekStart = data?.config.week_starts_on ?? "monday";
  const nowDate = new Date();
  const activeCursor = cursor ?? { year: nowDate.getFullYear(), month: nowDate.getMonth() + 1 };

  const monthWeeks = useMemo(
    () => buildMonthGrid(activeCursor.year, activeCursor.month, dayMap, weekStartsOn),
    [activeCursor.year, activeCursor.month, dayMap, weekStartsOn],
  );
  const monthStats = useMemo(
    () => computeMonthStats(activeCursor.year, activeCursor.month, dayMap),
    [activeCursor.year, activeCursor.month, dayMap],
  );
  const monthScale = useMemo(() => {
    const vals: number[] = [];
    for (const w of monthWeeks) {
      for (const c of w.cells) {
        if (c.inMonth && c.data && c.data.n > 0) vals.push(c.data.net);
      }
    }
    return computeScale(vals);
  }, [monthWeeks]);

  const heatmap = useMemo(
    () => buildYearHeatmap(activeCursor.year, dayMap, weekStartsOn),
    [activeCursor.year, dayMap, weekStartsOn],
  );

  // Dashboard card can be hidden via plugin config.
  if (embedded && data && !data.config.show_on_dashboard) return null;

  const jumpLatest = () => {
    if (!data?.max_date) return;
    const p = parseYmd(data.max_date);
    setCursor({ year: p.year, month: p.month });
  };

  const toggleDay = (date: string) => {
    setSelectedDate((prev) => (prev === date ? null : date));
  };

  const stepPeriod = (delta: number) => {
    if (activeMode === "month") {
      setCursor(shiftMonth(activeCursor.year, activeCursor.month, delta));
    } else {
      setCursor({ year: activeCursor.year + delta, month: activeCursor.month });
    }
  };

  const stats = activeMode === "month" ? monthStats : heatmap.stats;
  const periodText = activeMode === "month" ? monthLabel(activeCursor.year, activeCursor.month, lang) : String(activeCursor.year);
  const wds = weekdayHeaders(T, weekStartsOn);
  const wdShorts = weekdayShortLabels(T, weekStartsOn);
  const hasAnyTrades = (data?.days.length ?? 0) > 0;

  const content = !data ? (
    err ? (
      <ErrorState title={T.loadErrTitle} detail={err} onRetry={() => setRound((n) => n + 1)} retryLabel={T.retry} />
    ) : (
      <Loading label={T.loading} className="cal-root">
        {!embedded && (
          <h1>
            <SkeletonText lines={2} widths={["72%", "42%"]} />
          </h1>
        )}
        <SkeletonCard lines={2} block={embedded ? 220 : 320} />
      </Loading>
    )
  ) : (
    <>
      {err && <p className="error small">{err}</p>}
      <div className="cal-toolbar">
        {!embedded && onAccountChange && (
          <select
            aria-label={T.filterAccount}
            value={account ?? ""}
            onChange={(e) => onAccountChange(e.target.value ? Number(e.target.value) : null)}
          >
            <option value="">{T.allAccounts}</option>
            {accounts.map((a) => (
              <option key={a.id} value={a.id}>
                {a.label}
              </option>
            ))}
          </select>
        )}
        <div className="seg" role="group" aria-label={T.title}>
          <button type="button" className={activeMode === "month" ? "on" : ""} onClick={() => setMode("month")}>
            {T.modeMonth}
          </button>
          <button type="button" className={activeMode === "year" ? "on" : ""} onClick={() => setMode("year")}>
            {T.modeYear}
          </button>
        </div>
        <div className="cal-toolbar-end">
          <div className="cal-nav">
            <button
              type="button"
              className="secondary cal-nav-btn"
              aria-label={activeMode === "month" ? T.prevMonth : T.prevYear}
              onClick={() => stepPeriod(-1)}
            >
              ‹
            </button>
            <span className="cal-period-label">{periodText}</span>
            <button
              type="button"
              className="secondary cal-nav-btn"
              aria-label={activeMode === "month" ? T.nextMonth : T.nextYear}
              onClick={() => stepPeriod(1)}
            >
              ›
            </button>
          </div>
          {data.max_date && (
            <button type="button" className="link" onClick={jumpLatest}>
              {T.latest}
            </button>
          )}
        </div>
      </div>

      {!embedded && (
        <header className="finding">
          <h1>
            {hasAnyTrades
              ? rich(activeMode === "month" ? T.findMonth : T.findYear, {
                  period: periodText,
                  days: <b className="fig">{String(stats.tradingDays)}</b>,
                  n: <b className="fig">{String(stats.n)}</b>,
                  net: <b className={`fig ${tone(stats.net)}`}>{money(stats.net)}</b>,
                })
              : T.findEmpty}
          </h1>
          <p className="finding-sub">{T.subtitle}</p>
        </header>
      )}

      {hasAnyTrades && <PeriodFacts T={T} stats={stats} />}

      {!hasAnyTrades ? (
        <div className="empty">{T.emptyTrades}</div>
      ) : activeMode === "month" ? (
        <div className="cal-grid-card">
          <div className="cal-month-grid" role="grid" aria-label={periodText}>
            {wds.map((w, i) => (
              <div key={i} className="cal-wd">
                {w}
              </div>
            ))}
            <div className="cal-wd cal-wd-week">{T.weekHeader}</div>
            {monthWeeks.map((week) => (
              <Fragment key={week.summary.key}>
                {week.cells.map((cell) => {
                  const d = cell.data;
                  const interactive = cell.inMonth && !!d && d.n > 0;
                  const selected = selectedDate === cell.date;
                  const bg = interactive ? cellTint(d.net, monthScale) : undefined;
                  if (!interactive) {
                    return (
                      <div key={cell.date} className={cell.inMonth ? "cal-day empty" : "cal-day outside"}>
                        <div className="cal-day-top">
                          <span className="cal-day-num">{cell.day}</span>
                        </div>
                      </div>
                    );
                  }
                  const tradesTxt = d.n === 1 ? T.tradeOne : fill(T.tradesShort, { n: d.n });
                  return (
                    <button
                      key={cell.date}
                      type="button"
                      className={`cal-day has-data${selected ? " selected" : ""}`}
                      style={bg ? { background: bg } : undefined}
                      aria-pressed={selected}
                      aria-label={`${cell.date} ${money(d.net)} (${tradesTxt})`}
                      onClick={() => toggleDay(cell.date)}
                    >
                      <div className="cal-day-top">
                        <span className="cal-day-num">{cell.day}</span>
                        {d.broken > 0 && (
                          <span className="cal-flag-dot" title={fill(T.brokenDot, { n: d.broken })} aria-hidden="true" />
                        )}
                      </div>
                      <span className={`cal-day-pnl cal-day-pnl-full ${tone(d.net)}`}>{money(d.net)}</span>
                      <span className={`cal-day-pnl cal-day-pnl-compact ${tone(d.net)}`}>{money(d.net, true)}</span>
                      <span className="cal-day-meta">{tradesTxt}</span>
                    </button>
                  );
                })}
                <div className="cal-week-total">
                  <span className="cal-week-label">{T.weekHeader}</span>
                  <span className={`cal-week-pnl ${week.summary.n > 0 ? tone(week.summary.net) : "muted"}`}>
                    {week.summary.n > 0 ? money(week.summary.net, true) : "—"}
                  </span>
                  {week.summary.n > 0 && (
                    <span className="cal-week-meta">
                      {week.summary.n === 1 ? T.tradeOne : fill(T.tradesShort, { n: week.summary.n })}
                    </span>
                  )}
                </div>
              </Fragment>
            ))}
          </div>
          {stats.n === 0 && <p className="muted small">{T.emptyMonth}</p>}
          <HeatLegend T={T} />
        </div>
      ) : (
        <div className="cal-grid-card">
          <div className="cal-heat-bar" role="status" aria-live="polite">
            {hoveredCell ? (
              <span>
                <strong>{hoveredCell.date}</strong>{" "}
                {hoveredCell.data && hoveredCell.data.n > 0 ? (
                  <>
                    <span className={tone(hoveredCell.data.net)}>{money(hoveredCell.data.net)}</span>
                    {" · "}
                    {fill(T.daySummary, {
                      n: hoveredCell.data.n,
                      w: hoveredCell.data.wins,
                      l: hoveredCell.data.losses,
                    })}
                  </>
                ) : (
                  T.dayEmpty
                )}
              </span>
            ) : (
              <span>{T.hoverHint}</span>
            )}
            <HeatLegend T={T} />
          </div>
          <div className="cal-heat-scroll">
            <div className="cal-heat-layout">
              <span />
              <div className="cal-heat-months" style={{ width: heatmap.weeks.length * 16 - 3 }}>
                {heatmap.months.map((ml) => (
                  <span key={ml.month} className="cal-heat-month" style={{ left: ml.weekIndex * 16 }}>
                    {shortMonthLabel(ml.month, lang)}
                  </span>
                ))}
              </div>
              <div className="cal-heat-wds" aria-hidden="true">
                {wdShorts.map((w, i) => (
                  <span key={i} className="cal-heat-wd">
                    {i % 2 === 0 ? w : ""}
                  </span>
                ))}
              </div>
              <div className="cal-heat-weeks" role="grid" aria-label={periodText}>
                {heatmap.weeks.map((col, wi) => (
                  <div key={wi} className="cal-heat-col">
                    {col.map((cell, di) => {
                      if (!cell) return <span key={di} className="cal-heat-cell blank" aria-hidden="true" />;
                      const hasData = !!cell.data && cell.data.n > 0;
                      const selected = selectedDate === cell.date;
                      const bg = hasData ? cellTint(cell.data!.net, heatmap.scale, 22, 88) : undefined;
                      if (!hasData) {
                        return (
                          <span
                            key={cell.date}
                            className="cal-heat-cell"
                            onMouseEnter={() => setHoveredCell({ date: cell.date, data: null })}
                            onMouseLeave={() => setHoveredCell(null)}
                          />
                        );
                      }
                      return (
                        <button
                          key={cell.date}
                          type="button"
                          className={`cal-heat-cell${selected ? " selected" : ""}`}
                          style={bg ? { background: bg } : undefined}
                          aria-pressed={selected}
                          aria-label={`${cell.date} ${money(cell.data!.net)}`}
                          onMouseEnter={() => setHoveredCell({ date: cell.date, data: cell.data })}
                          onMouseLeave={() => setHoveredCell(null)}
                          onFocus={() => setHoveredCell({ date: cell.date, data: cell.data })}
                          onClick={() => toggleDay(cell.date)}
                        />
                      );
                    })}
                  </div>
                ))}
              </div>
            </div>
          </div>
          {stats.n === 0 && <p className="muted small">{T.emptyYear}</p>}
        </div>
      )}

      {selectedDate && (
        <DayDrilldown
          T={T}
          lang={lang}
          date={selectedDate}
          detail={detail}
          loading={detailLoading}
          error={detailErr}
          accounts={accounts}
          showJumpMonth={activeMode === "year"}
          onJumpMonth={() => {
            const p = parseYmd(selectedDate);
            setCursor({ year: p.year, month: p.month });
            setMode("month");
          }}
          onClose={() => setSelectedDate(null)}
        />
      )}
    </>
  );

  if (embedded) {
    return (
      <section className="log-sec cal-card-wrap">
        <div className="sec-head">
          <h2>{T.title}</h2>
          <a className="link" href="#calendar">
            {T.openFull}
          </a>
        </div>
        <div className="cal-root">{content}</div>
      </section>
    );
  }
  return <section className="log cal-root">{content}</section>;
}

/** Standalone Review page (#calendar, slot nav.page). */
export function CalendarPage({ accounts: given }: { accounts?: Account[] }) {
  const [fetched, setFetched] = useState<Account[]>([]);
  const [account, setAccount] = useState<number | null>(null);
  useEffect(() => {
    if (!given) api<Account[]>("GET", "/accounts").then(setFetched, () => setFetched([]));
  }, [given]);
  return <PnlCalendar embedded={false} accounts={given ?? fetched} account={account} onAccountChange={setAccount} />;
}

/** Full-width Dashboard section (slot dashboard.card). */
export function CalendarCard({ account = null, accounts: given }: { account?: number | null; days?: number | null; accounts?: Account[] }) {
  const [fetched, setFetched] = useState<Account[]>([]);
  useEffect(() => {
    if (!given) api<Account[]>("GET", "/accounts").then(setFetched, () => setFetched([]));
  }, [given]);
  return <PnlCalendar embedded={true} accounts={given ?? fetched} account={account} />;
}
