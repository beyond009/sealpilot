import { useEffect, useState } from "react";
import { api, errorText, type Account, type Dashboard as Dash, type Group, type Summary } from "./api";
import { EquityChart, MonthlyBars } from "./charts";
import { holdText, money, num, pct, shortDate, tone, tzOffset } from "./format";
import { IconInsight } from "./icons";
import { useLang, useT } from "./i18n";

export type View = { account: number | null; days: number | null };

export function ViewFilters({ view, setView, accounts }: { view: View; setView: (v: View) => void; accounts: Account[] }) {
  const t = useT();
  return (
    <div className="filters">
      <select value={view.account ?? ""} onChange={(e) => setView({ ...view, account: e.target.value ? Number(e.target.value) : null })}>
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
    </div>
  );
}

export function viewQuery(v: View): string {
  const q = new URLSearchParams({ tz: String(tzOffset()) });
  if (v.account !== null) q.set("account", String(v.account));
  if (v.days !== null) q.set("from", String(Date.now() - v.days * 86_400_000));
  return q.toString();
}

function Kpi({ label, value, sub, cls = "" }: { label: string; value: string; sub?: import("react").ReactNode; cls?: string }) {
  return (
    <div className="kpi">
      <div className="kpi-label">{label}</div>
      <div className={`kpi-value ${cls}`}>{value}</div>
      {sub && <div className="kpi-sub">{sub}</div>}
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
    <div className="card">
      <h3>{title}</h3>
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
    </div>
  );
}

export function Dashboard({ accounts }: { accounts: Account[] }) {
  const t = useT();
  const lang = useLang();
  const [view, setView] = useState<View>({ account: null, days: null });
  const [d, setD] = useState<Dash | null>(null);
  const [err, setErr] = useState("");
  const [table, setTable] = useState(false);
  useEffect(() => {
    api<Dash>("GET", `/dashboard?${viewQuery(view)}`).then(setD, (e) => setErr(errorText(e)));
  }, [view]);
  const label = (id: number) => accounts.find((a) => a.id === id)?.label ?? "";
  if (err) return <p className="error">{err}</p>;
  if (!d) return null;
  const s = d.summary;
  const ruleMax = Math.max(1, ...d.rules.map((r) => Math.abs(r.net)), Math.abs(d.clean.net), Math.abs(d.broken.net));
  return (
    <section>
      <ViewFilters view={view} setView={setView} accounts={accounts} />
      {s.n === 0 ? (
        <div className="empty">{t("noTrades")}</div>
      ) : (
        <>
          <div className="kpis">
            <div className="kpi hero">
              <div className="kpi-label">{t("kNet")}</div>
              <div className={`kpi-value ${tone(s.net)}`}>{money(s.net)}</div>
              {d.first_ms && d.last_ms ? (
                <div className="kpi-sub">
                  <span className="nowrap">{shortDate(d.first_ms)} –</span> <span className="nowrap">{shortDate(d.last_ms)}</span>
                </div>
              ) : null}
            </div>
            <Kpi label={t("kTrades")} value={String(s.n)} />
            <Kpi label={t("kWin")} value={pct(s.win_rate)} />
            <Kpi label={t("kAvg")} value={`${money(s.avg_win)} / ${money(s.avg_loss)}`} />
            <Kpi label={t("kPf")} value={num(s.profit_factor)} cls={s.profit_factor !== null && s.profit_factor < 1 ? "neg" : ""} />
            <Kpi label={t("kDd")} value={money(-d.max_drawdown)} cls="neg" />
          </div>
          {d.top_losses.length > 0 && d.top_loss_share > 0 && (
            <div className="insight">
              <IconInsight />
              <p>{t("headline", { k: d.top_losses.length, net: money(d.without_top.net), pf: num(d.without_top.profit_factor), share: pct(d.top_loss_share) })}</p>
            </div>
          )}
          <div className="card">
            <div className="card-head">
              <h3>{t("equity")}</h3>
            </div>
            <EquityChart points={d.equity} label={t("equity")} />
          </div>
          <div className="card">
            <div className="card-head">
              <h3>{t("monthly")}</h3>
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
                      <td className="r">{money(m.net)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            ) : (
              <MonthlyBars groups={d.monthly} netLabel={t("net")} tradesLabel={t("trades")} />
            )}
          </div>
          <div className="card">
            <h3>{t("ruleCost")}</h3>
            <p className="muted small">{t("ruleCostIntro")}</p>
            <table>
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
                      <td>{t(`h_${r.rule}`)}</td>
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
          </div>
          <div className="two">
            <GroupTable title={t("holdTitle")} rows={d.hold} keyLabel={t("bucket")} />
            <GroupTable title={t("dirTitle")} rows={d.directions} keyLabel={t("dir")} labelOf={(k) => t(k)} />
          </div>
          <div className="two">
            <GroupTable title={`${t("instTitle")} · ${t("worst")}`} rows={d.instruments.slice(0, 8)} keyLabel={t("inst")} />
            <GroupTable title={`${t("instTitle")} · ${t("best")}`} rows={[...d.instruments].reverse().slice(0, 8)} keyLabel={t("inst")} />
          </div>
          <div className="card">
            <h3>{t("topLosses")}</h3>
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
                    <td>{t(r.dir)}</td>
                    <td className="r nowrap">{holdText(r.closed_ms - r.opened_ms, lang)}</td>
                    <td className="r">{r.orders ? `${r.adds_loser}/${r.orders}` : "—"}</td>
                    <td className={`r strong ${tone(r.net)}`}>{money(r.net)}</td>
                    <td>
                      {r.rules.map((x) => (
                        <span key={x} className="chip">
                          {t(`h_${x}`)}
                        </span>
                      ))}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            </div>
          </div>
          <div className="card">
            <h3>{t("costs")}</h3>
            <div className="mini-stats">
              <Kpi label={t("fees")} value={money(s.fee)} cls={tone(s.fee)} />
              <Kpi label={t("funding")} value={money(s.funding)} cls={tone(s.funding)} />
              <Kpi label={t("takerShare")} value={pct(d.taker_share)} />
            </div>
          </div>
        </>
      )}
    </section>
  );
}
