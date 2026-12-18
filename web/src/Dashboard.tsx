import { useEffect, useState } from "react";
import { api, errorText, type Account, type Dashboard as Dash, type Group, type Summary } from "./api";
import { EquityChart, MonthlyBars } from "./charts";
import { holdText, money, num, pct, shortDate, tzOffset } from "./format";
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

function Tile({ label, value, sub }: { label: string; value: string; sub?: import("react").ReactNode }) {
  return (
    <div className="tile">
      <div className="tile-label">{label}</div>
      <div className="tile-value">{value}</div>
      {sub && <div className="tile-sub">{sub}</div>}
    </div>
  );
}

function SummaryCells({ s }: { s: Summary }) {
  return (
    <>
      <td className="r">{s.n}</td>
      <td className="r">{s.n ? pct(s.win_rate) : "—"}</td>
      <td className="r">{s.n ? money(s.avg_win) : "—"}</td>
      <td className="r">{s.n ? money(s.avg_loss) : "—"}</td>
      <td className="r strong">{money(s.net)}</td>
    </>
  );
}

function GroupTable({ title, rows, keyLabel, labelOf }: { title: string; rows: Group[]; keyLabel: string; labelOf?: (k: string) => string }) {
  const t = useT();
  return (
    <div className="card">
      <h3>{title}</h3>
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
  return (
    <section>
      <ViewFilters view={view} setView={setView} accounts={accounts} />
      {s.n === 0 ? (
        <p className="muted">{t("noTrades")}</p>
      ) : (
        <>
          <div className="tiles">
            <Tile label={t("kNet")} value={money(s.net)} sub={d.first_ms && d.last_ms ? <><span className="nowrap">{shortDate(d.first_ms)} –</span> <span className="nowrap">{shortDate(d.last_ms)}</span></> : undefined} />
            <Tile label={t("kTrades")} value={String(s.n)} />
            <Tile label={t("kWin")} value={pct(s.win_rate)} />
            <Tile label={t("kAvg")} value={`${money(s.avg_win)} / ${money(s.avg_loss)}`} />
            <Tile label={t("kPf")} value={num(s.profit_factor)} />
            <Tile label={t("kDd")} value={money(-d.max_drawdown)} />
          </div>
          {d.top_losses.length > 0 && d.top_loss_share > 0 && (
            <p className="headline">
              {t("headline", { k: d.top_losses.length, net: money(d.without_top.net), pf: num(d.without_top.profit_factor), share: pct(d.top_loss_share) })}
            </p>
          )}
          <div className="card">
            <h3>{t("equity")}</h3>
            <EquityChart points={d.equity} label={t("equity")} />
          </div>
          <div className="card">
            <div className="row-between">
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
                </tr>
              </thead>
              <tbody>
                {d.rules
                  .filter((r) => r.n > 0)
                  .map((r) => (
                    <tr key={r.rule}>
                      <td>{t(`h_${r.rule}`)}</td>
                      <td className="r">{r.n}</td>
                      <td className="r">{money(r.net)}</td>
                    </tr>
                  ))}
                <tr className="sep">
                  <td>{t("clean")}</td>
                  <td className="r">{d.clean.n}</td>
                  <td className="r strong">{money(d.clean.net)}</td>
                </tr>
                <tr>
                  <td>{t("broken")}</td>
                  <td className="r">{d.broken.n}</td>
                  <td className="r strong">{money(d.broken.net)}</td>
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
                    <td className="r strong">{money(r.net)}</td>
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
          <div className="card">
            <h3>{t("costs")}</h3>
            <p>
              {t("fees")} {money(s.fee)} · {t("funding")} {money(s.funding)} · {t("takerShare")} {pct(d.taker_share)}
            </p>
          </div>
        </>
      )}
    </section>
  );
}
