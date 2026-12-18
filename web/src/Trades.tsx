import { Fragment, Suspense, lazy, useEffect, useMemo, useState } from "react";
import { api, errorText, type Account, type TripRow } from "./api";
import { ViewFilters, viewQuery, type View } from "./Dashboard";
import { dateTime, holdText, money, tone } from "./format";
import { rich } from "./rich";
import { RuleFlag } from "./RuleFlag";
import { useLang, useT } from "./i18n";
import { TradeDetail, useAiView } from "./Ai";

const RULES = ["loss_cap", "long_hold", "add_loser", "crowded", "win_rush", "daily_limit", "liquidation", "off_list"];
type SortKey = "closed_ms" | "net" | "hold";

// The chart engine loads the first time a trade is opened, not with the page.
const TradeChart = lazy(() => import("./TradeChart").then((m) => ({ default: m.TradeChart })));
const PAGE = 100;

export function Trades({ accounts }: { accounts: Account[] }) {
  const t = useT();
  const lang = useLang();
  const [view, setView] = useState<View>({ account: null, days: null });
  const [rows, setRows] = useState<TripRow[] | null>(null);
  const [err, setErr] = useState("");
  const [search, setSearch] = useState("");
  const [rule, setRule] = useState("");
  const [sort, setSort] = useState<{ key: SortKey; desc: boolean }>({ key: "closed_ms", desc: true });
  // A long history renders a page at a time; any filter or sort change starts again at the top.
  const [limit, setLimit] = useState(PAGE);
  // The trade whose chart is open (account and key), one at a time.
  const [open, setOpen] = useState<string | null>(null);
  const [ai] = useAiView();
  const reviewOn = !!ai?.settings.enabled && !!ai.settings.features.trade_review;
  useEffect(() => setLimit(PAGE), [view, search, rule, sort]);
  useEffect(() => {
    api<TripRow[]>("GET", `/trips?${viewQuery(view)}`).then(setRows, (e) => setErr(errorText(e)));
  }, [view]);
  const label = (id: number) => accounts.find((a) => a.id === id)?.label ?? "";
  const shown = useMemo(() => {
    const q = search.trim().toUpperCase();
    const out = (rows ?? []).filter(
      (r) =>
        (!q || r.inst.toUpperCase().includes(q)) &&
        (rule === "" || (rule === "none" ? r.rules.length === 0 : rule === "any" ? r.rules.length > 0 : r.rules.includes(rule))),
    );
    const val = (r: TripRow) => (sort.key === "hold" ? r.closed_ms - r.opened_ms : r[sort.key]);
    return out.sort((a, b) => (sort.desc ? val(b) - val(a) : val(a) - val(b)));
  }, [rows, search, rule, sort]);
  if (err) return <p className="error">{err}</p>;
  const head = (key: SortKey, text: string) => (
    <th className="r sortable" aria-sort={sort.key === key ? (sort.desc ? "descending" : "ascending") : "none"}>
      <button className="link" onClick={() => setSort({ key, desc: sort.key === key ? !sort.desc : true })}>
        {text}
        {sort.key === key ? (sort.desc ? " ↓" : " ↑") : ""}
      </button>
    </th>
  );
  const total = shown.reduce((s, r) => s + r.net, 0);
  const broken = shown.filter((r) => r.rules.length > 0);
  const brokenNet = broken.reduce((s, r) => s + r.net, 0);
  return (
    <section className="log">
      <ViewFilters view={view} setView={setView} accounts={accounts} />
      <header className="finding">
        <h1>
          {rich(t("find_trades"), { n: <b className="fig">{String(shown.length)}</b>, net: <b className={`fig ${tone(total)}`}>{money(total)}</b> })}{" "}
          {broken.length > 0 &&
            rich(t("find_trades_broken"), { b: <b className="fig">{String(broken.length)}</b>, bnet: <b className={`fig ${tone(brokenNet)}`}>{money(brokenNet)}</b> })}
        </h1>
        <p className="finding-sub">{t("clickForChart")}</p>
      </header>
      <div className="filters">
        <input placeholder={t("search")} value={search} onChange={(e) => setSearch(e.target.value)} />
        <select value={rule} onChange={(e) => setRule(e.target.value)}>
          <option value="">{t("rule")}: —</option>
          <option value="any">{t("anyRule")}</option>
          <option value="none">{t("noRule")}</option>
          {RULES.map((r) => (
            <option key={r} value={r}>
              {t(`h_${r}`)}
            </option>
          ))}
        </select>
        
      </div>
      <div className="card scroll table-card">
        <table>
          <thead>
            <tr>
              {head("closed_ms", t("closed"))}
              <th>{t("inst")}</th>
              <th>{t("dir")}</th>
              {head("hold", t("hold"))}
              <th className="r">
                {t("entry")} → {t("exit")}
              </th>
              <th className="r">{t("size")}</th>
              <th className="r">{t("adds")}</th>
              <th className="r">
                {t("fees")}
                <br />
                <span className="sub">{t("funding")}</span>
              </th>
              {head("net", t("net"))}
              <th>{t("rule")}</th>
            </tr>
          </thead>
          <tbody>
            {shown.slice(0, limit).map((r) => {
              const id = `${r.account_id}-${r.key}`;
              return (
              <Fragment key={id}>
              <tr className={open === id ? "trip-row open" : "trip-row"} onClick={() => setOpen(open === id ? null : id)} aria-expanded={open === id}>
                <td className="nowrap stacked">
                  {dateTime(r.closed_ms).slice(0, 10)}
                  <span className="sub">{dateTime(r.closed_ms).slice(11)}</span>
                </td>
                <td className="nowrap" title={r.inst}>
                  {r.base} <span className="muted small">{label(r.account_id)}</span>
                </td>
                <td className="nowrap">
                  <span className={`dir-pill dir-${r.dir}`}>{t(r.dir)}</span>
                  {r.leverage ? <span className="muted small"> {r.leverage}×</span> : null}
                </td>
                <td className="r nowrap" title={r.carried ? t("carried") : undefined}>
                  {r.carried ? "≥ " : ""}
                  {holdText(r.closed_ms - r.opened_ms, lang)}
                </td>
                <td className="r nowrap">
                  {r.entry_px.toPrecision(5)}
                  <span className="sub">→ {r.exit_px.toPrecision(5)}</span>
                </td>
                <td className="r">{money(r.notional).replace("+", "")}</td>
                <td className="r">{r.orders ? `${r.adds_loser}/${r.orders}` : "—"}</td>
                <td className="r nowrap">
                  {money(r.fee)}
                  <span className="sub">{money(r.funding)}</span>
                </td>
                <td className={`r strong ${tone(r.net)}`}>{money(r.net)}</td>
                <td className="rules-cell">
                  {r.liquidated && <RuleFlag strong>{t("liquidated")}</RuleFlag>}
                  {r.rules
                    .filter((x) => x !== "liquidation")
                    .map((x) => (
                      <RuleFlag key={x}>{t(`h_${x}`)}</RuleFlag>
                    ))}
                </td>
              </tr>
              {open === id && (
                <tr className="detail-row">
                  <td colSpan={10}>
                    <TradeDetail
                      account={r.account_id}
                      tradeKey={r.key}
                      reviewOn={reviewOn}
                      chart={(marks) => (
                        <Suspense fallback={<p className="muted small">…</p>}>
                          <TradeChart trip={r} marks={marks} />
                        </Suspense>
                      )}
                    />
                  </td>
                </tr>
              )}
              </Fragment>
              );
            })}
          </tbody>
        </table>
        {shown.length > limit ? (
          <div className="more">
            <button className="secondary" onClick={() => setLimit(limit + PAGE)}>
              {t("showMore", { n: Math.min(PAGE, shown.length - limit), left: shown.length - limit })}
            </button>
          </div>
        ) : null}
      </div>
    </section>
  );
}
