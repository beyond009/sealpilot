import { Slot } from "@sealpilot/plugin-client/host";
import { useEffect, useState } from "react";
import { api, errorText, type Account, type Dashboard as Dash, type Group, type Summary } from "./api";
import { EquityChart, MonthlyBars } from "./charts";
import { holdText, money, num, pct, shortDate, tone, tzOffset } from "./format";
import { rich } from "./rich";
import { RuleFlag } from "./RuleFlag";
import { useLang, useT } from "./i18n";
import { Refreshing, useStaggerOnce } from "@sealpilot/ui";
import { DashboardSkeleton, LoadError } from "./loading";

export type View = { account: number | null; days: number | null };

export function ViewFilters({ view, setView, accounts, busy = false }: { view: View; setView: (v: View) => void; accounts: Account[]; busy?: boolean }) {
  const t = useT();
  return (
    <div className="filters">
      <select aria-label={t("filterAccount")} value={view.account ?? ""} onChange={(e) => setView({ ...view, account: e.target.value ? Number(e.target.value) : null })}>
        <option value="">{t("allAccounts")}</option>
        {accounts.map((a) => (
          <option key={a.id} value={a.id}>
            {a.label}
          </option>
        ))}
      </select>
      <div className="seg" role="group" aria-label={t("period")}>
        {[null, 30, 90, 365].map((d) => (
          <button key={d ?? 0} className={view.days === d ? "on" : ""} onClick={() => setView({ ...view, days: d })}>
            {t(d === null ? "pAll" : `p${d}`)}
          </button>
        ))}
      </div>
      <Refreshing active={busy} label={t("ldRefreshing")} />
    </div>
  );
}

export function viewQuery(v: View): string {
  const q = new URLSearchParams({ tz: String(tzOffset()) });
  if (v.account !== null) q.set("account", String(v.account));
  if (v.days !== null) q.set("from", String(Date.now() - v.days * 86_400_000));
  return q.toString();
}

/** A figure inside a headline sentence: condensed, large, coloured by sign when it is money. */
function Fig({ children, cls = "" }: { children: string; cls?: string }) {
  return <b className={`fig ${cls}`}>{children}</b>;
}

/** One fact on the log line under the headline. */
function Fact({ label, value, cls = "" }: { label: string; value: string; cls?: string }) {
  return (
    <div className="fact">
      <dt>{label}</dt>
      <dd className={cls}>{value}</dd>
    </div>
  );
}

/** A thin bar in a table cell, its length relative to the largest value in the column. */
function NetBar({ v, max }: { v: number; max: number }) {
  return (
    <span className="netbar" aria-hidden="true">
      <i className={tone(v)} style={{ width: `${max ? Math.max(2, (Math.abs(v) / max) * 100) : 0}%` }} />
    </span>
  );
}

function SummaryCells({ s }: { s: Summary }) {
  return (
    <>
      <td className="r">{s.n}</td>
      <td className="r">{s.n ? pct(s.win_rate) : "—"}</td>
      <td className="r">{s.n ? money(s.avg_win) : "—"}</td>
      <td className="r">{s.n ? money(s.avg_loss) : "—"}</td>
      <td className={`r strong ${tone(s.net)}`}>{money(s.net)}</td>
    </>
  );
}

function GroupTable({ title, rows, keyLabel, labelOf }: { title: string; rows: Group[]; keyLabel: string; labelOf?: (k: string) => string }) {
  const t = useT();
  return (
    <section className="log-sec">
      <h2>{title}</h2>
      <div className="scroll-x">
        <table>
          <thead>
            <tr>
              <th>{keyLabel}</th>
              <th className="r">{t("trades")}</th>
              <th className="r">{t("winRate")}</th>
              <th className="r">{t("avgWin")}</th>
              <th className="r">{t("avgLoss")}</th>
              <th className="r">{t("net")}</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((g) => (
              <tr key={g.key}>
                <td className="nowrap">{labelOf ? labelOf(g.key) : g.key}</td>
                <SummaryCells s={g} />
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

export function Dashboard({ accounts }: { accounts: Account[] }) {
  const t = useT();
  const lang = useLang();
  const [view, setView] = useState<View>({ account: null, days: null });
  const [d, setD] = useState<Dash | null>(null);
  const [err, setErr] = useState("");
  const [table, setTable] = useState(false);
  const [loading, setLoading] = useState(true);
  const [round, setRound] = useState(0);
  useEffect(() => {
    let live = true;
    setLoading(true);
    setErr("");
    api<Dash>("GET", `/dashboard?${viewQuery(view)}`)
      .then((x) => live && setD(x), (e) => live && setErr(errorText(e)))
      .finally(() => live && setLoading(false));
    return () => {
      live = false;
    };
  }, [view, round]);
  const stagger = useStaggerOnce(!!d);
  const label = (id: number) => accounts.find((a) => a.id === id)?.label ?? "";
  // First load: the filters for real (they never move), the rest as a skeleton, or the error with a retry.
  // Changing a filter keeps the old numbers on screen, marked as updating, until the new ones arrive.
  if (!d)
    return (
      <section className="log">
        <ViewFilters view={view} setView={setView} accounts={accounts} />
        {err ? <LoadError error={err} onRetry={() => setRound((n) => n + 1)} /> : <DashboardSkeleton />}
      </section>
    );
  const s = d.summary;
  const ruleMax = Math.max(1, ...d.rules.map((r) => Math.abs(r.net)), Math.abs(d.clean.net), Math.abs(d.broken.net));
  const top = d.top_losses.length > 0 && d.top_loss_share > 0;
  return (
    <section className={loading ? "log is-refreshing" : "log"}>
      <ViewFilters view={view} setView={setView} accounts={accounts} busy={loading} />
      {err && <p className="error small">{err}</p>}
      {s.n === 0 ? (
        <div className="empty">{t("noTrades")}</div>
      ) : (
        <>
          <header className="finding">
            <h1>
              {rich(t("find_dash"), { n: <Fig>{String(s.n)}</Fig>, net: <Fig cls={tone(s.net)}>{money(s.net)}</Fig> })}{" "}
              {top &&
                rich(t("find_dash_top"), {
                  k: <Fig>{String(d.top_losses.length)}</Fig>,
                  share: <Fig cls="neg">{pct(d.top_loss_share)}</Fig>,
                  without: <Fig cls={tone(d.without_top.net)}>{money(d.without_top.net)}</Fig>,
                  pf: <Fig>{num(d.without_top.profit_factor)}</Fig>,
                })}
            </h1>
            {d.first_ms && d.last_ms ? (
              <p className="finding-sub">
                {shortDate(d.first_ms)} – {shortDate(d.last_ms)}
              </p>
            ) : null}
          </header>
          <dl className={`facts ${stagger}`}>
            <Fact label={t("kWin")} value={pct(s.win_rate)} />
            <Fact label={t("kAvg")} value={`${money(s.avg_win)} / ${money(s.avg_loss)}`} />
            <Fact label={t("kPf")} value={num(s.profit_factor)} cls={s.profit_factor !== null && s.profit_factor < 1 ? "neg" : ""} />
            <Fact label={t("kDd")} value={money(-d.max_drawdown)} cls="neg" />
          </dl>

          <section className="log-sec plot">
            <h2>{t("equity")}</h2>
            <EquityChart points={d.equity} label={t("equity")} />
          </section>

          <section className="log-sec plot">
            <div className="sec-head">
              <h2>{t("monthly")}</h2>
              <button className="link" onClick={() => setTable(!table)}>
                {t("showTable")}
              </button>
            </div>
            {table ? (
              <table>
                <thead>
                  <tr>
                    <th>{t("month")}</th>
                    <th className="r">{t("trades")}</th>
                    <th className="r">{t("net")}</th>
                  </tr>
                </thead>
                <tbody>
                  {d.monthly.map((m) => (
                    <tr key={m.key}>
                      <td>{m.key}</td>
                      <td className="r">{m.n}</td>
                      <td className={`r ${tone(m.net)}`}>{money(m.net)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            ) : (
              <MonthlyBars groups={d.monthly} netLabel={t("net")} tradesLabel={t("trades")} />
            )}
          </section>

          <section className="log-sec">
            <h2>{t("ruleCost")}</h2>
            <p className="sec-intro">{t("ruleCostIntro")}</p>
            <table className="rule-cost">
              <thead>
                <tr>
                  <th>{t("rule")}</th>
                  <th className="r">{t("trades")}</th>
                  <th className="r">{t("net")}</th>
                  <th className="bar-col" />
                </tr>
              </thead>
              <tbody>
                {d.rules
                  .filter((r) => r.n > 0)
                  .map((r) => (
                    <tr key={r.rule}>
                      <td>
                        <RuleFlag>{t(`h_${r.rule}`)}</RuleFlag>
                      </td>
                      <td className="r">{r.n}</td>
                      <td className={`r ${tone(r.net)}`}>{money(r.net)}</td>
                      <td className="bar-col">
                        <NetBar v={r.net} max={ruleMax} />
                      </td>
                    </tr>
                  ))}
                <tr className="sep">
                  <td>{t("clean")}</td>
                  <td className="r">{d.clean.n}</td>
                  <td className={`r strong ${tone(d.clean.net)}`}>{money(d.clean.net)}</td>
                  <td className="bar-col">
                    <NetBar v={d.clean.net} max={ruleMax} />
                  </td>
                </tr>
                <tr>
                  <td>{t("broken")}</td>
                  <td className="r">{d.broken.n}</td>
                  <td className={`r strong ${tone(d.broken.net)}`}>{money(d.broken.net)}</td>
                  <td className="bar-col">
                    <NetBar v={d.broken.net} max={ruleMax} />
                  </td>
                </tr>
              </tbody>
            </table>
          </section>

          <Slot name="dashboard.card" className="plugin-cards" props={{ account: view.account, days: view.days, accounts }} />
          <div className="two">
            <GroupTable title={t("holdTitle")} rows={d.hold} keyLabel={t("bucket")} />
            <GroupTable title={t("dirTitle")} rows={d.directions} keyLabel={t("dir")} labelOf={(k) => t(k)} />
          </div>
          <div className="two">
            <GroupTable title={t("instWorst")} rows={d.instruments.slice(0, 8)} keyLabel={t("inst")} />
            <GroupTable title={t("instBest")} rows={[...d.instruments].reverse().slice(0, 8)} keyLabel={t("inst")} />
          </div>

          <section className="log-sec">
            <h2>{t("topLosses")}</h2>
            <div className="scroll-x">
              <table>
                <thead>
                  <tr>
                    <th>{t("opened")}</th>
                    <th>{t("inst")}</th>
                    <th>{t("dir")}</th>
                    <th className="r">{t("hold")}</th>
                    <th className="r">{t("adds")}</th>
                    <th className="r">{t("net")}</th>
                    <th>{t("rule")}</th>
                  </tr>
                </thead>
                <tbody>
                  {d.top_losses.map((r) => (
                    <tr key={`${r.account_id}-${r.key}`}>
                      <td className="nowrap">{shortDate(r.opened_ms)}</td>
                      <td className="nowrap">
                        {r.base} <span className="muted small">{label(r.account_id)}</span>
                      </td>
                      <td>
                        <span className={`dir-pill dir-${r.dir}`}>{t(r.dir)}</span>
                      </td>
                      <td className="r nowrap">{holdText(r.closed_ms - r.opened_ms, lang)}</td>
                      <td className="r">{r.orders ? `${r.adds_loser}/${r.orders}` : "—"}</td>
                      <td className={`r strong ${tone(r.net)}`}>{money(r.net)}</td>
                      <td className="flags">
                        {r.rules.map((x) => (
                          <RuleFlag key={x}>{t(`h_${x}`)}</RuleFlag>
                        ))}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </section>

          <section className="log-sec">
            <h2>{t("costs")}</h2>
            <dl className="facts">
              <Fact label={t("fees")} value={money(s.fee)} cls={tone(s.fee)} />
              <Fact label={t("funding")} value={money(s.funding)} cls={tone(s.funding)} />
              <Fact label={t("takerShare")} value={pct(d.taker_share)} />
            </dl>
          </section>
        </>
      )}
    </section>
  );
}
