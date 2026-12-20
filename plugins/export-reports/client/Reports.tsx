// The reports page (slot nav.page, key "reports"). Files are fetched and saved through a blob link, so a failure
// shows as a toast instead of a broken download; the review opens in a new tab as the server's self-contained
// page (no scripts; print it to PDF).
import { BusyLabel, EmptyState, ErrorState, SkeletonRows, useAction, useToast } from "@sealpilot/ui";
import { useHostEnv } from "@sealpilot/plugin-client";
import { useCallback, useEffect, useState } from "react";
import { api, ApiError, errorText, type Account } from "../../../web/src/api";
import { money, pct, tone, tzOffset } from "../../../web/src/format";
import { fill, TEXT, type T } from "./i18n";

const BASE = "/p/export.reports";

type Years = { years: { year: number; trades: number; net: number }[]; trades: number; journal: { notes: boolean; plans: boolean } };
type Line = { asset: string; trades: number; wins: number; realised: number; fees: number; funding: number; net: number; gains: number; losses: number };
type Summary = { year: number; tz_offset_min: number; assets: Line[]; total: Line; unattached_funding: number; carried: number };
type Filters = { from: string; to: string; account: string; inst: string; dir: string; outcome: string };

function utc(o: number): string {
  const sign = o < 0 ? "−" : "+";
  const a = Math.abs(o);
  return `UTC${sign}${Math.floor(a / 60)}${a % 60 ? `:${String(a % 60).padStart(2, "0")}` : ""}`;
}

/** Fetches a file and saves it under the server's name. */
async function download(path: string): Promise<string> {
  const res = await fetch(`/api${BASE}${path}`, { credentials: "same-origin" });
  if (!res.ok) {
    const data = await res.json().catch(() => ({}));
    throw new ApiError(res.status, data.error ?? `HTTP ${res.status}`, data.details);
  }
  const name = /filename="([^"]+)"/.exec(res.headers.get("content-disposition") ?? "")?.[1] ?? path.split("?")[0].slice(1);
  const url = URL.createObjectURL(await res.blob());
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
  return name;
}

export function Reports() {
  const { lang } = useHostEnv();
  const T = TEXT[lang];
  const [accounts, setAccounts] = useState<Account[]>([]);
  useEffect(() => {
    api<Account[]>("GET", "/accounts").then((l) => setAccounts(l.filter((a) => a.account_kind !== "pending")), () => setAccounts([]));
  }, []);
  const [years, setYears] = useState<Years | null>(null);
  const [yearsErr, setYearsErr] = useState("");
  const loadYears = useCallback(
    () =>
      api<Years>("GET", `${BASE}/years?tz=${tzOffset()}`).then(
        (y) => {
          setYears(y);
          setYearsErr("");
        },
        (e) => setYearsErr(errorText(e)),
      ),
    [],
  );
  useEffect(() => void loadYears(), [loadYears]);
  const [year, setYear] = useState<number | null>(null);
  useEffect(() => {
    if (years && year === null && years.years.length > 0) setYear(years.years[0].year);
  }, [years, year]);

  return (
    <div className="rep log">
      <header className="finding">
        <h1>{T.title}</h1>
        <p className="finding-sub">{T.intro}</p>
      </header>
      <ExportCard T={T} accounts={accounts} />
      <div className="card">
        <h3>{T.taxTitle}</h3>
        {yearsErr ? (
          <ErrorState compact title={T.loadFailed} detail={yearsErr} onRetry={loadYears} retryLabel={T.retry} />
        ) : !years ? (
          <SkeletonRows rows={4} cols={7} numeric={[1, 2, 3, 4, 5, 6]} />
        ) : years.years.length === 0 || year === null ? (
          <EmptyState compact title={T.noYears} body={T.noYearsBody} />
        ) : (
          <YearSummary T={T} lang={lang} years={years} year={year} setYear={setYear} />
        )}
      </div>
      {years && years.years.length > 0 && year !== null && <ReviewCard T={T} lang={lang} year={year} years={years} />}
    </div>
  );
}

function ExportCard({ T, accounts }: { T: T; accounts: Account[] }) {
  const toast = useToast();
  const [f, setF] = useState<Filters>({ from: "", to: "", account: "", inst: "", dir: "", outcome: "" });
  const query = () => {
    const q = new URLSearchParams({ tz: String(tzOffset()) });
    for (const [k, v] of Object.entries(f)) if (v.trim()) q.set(k, v.trim());
    return q.toString();
  };
  const opts = { onOk: (name: string) => toast.ok(fill(T.downloaded, { name })), onError: (e: unknown) => toast.error(errorText(e)) };
  const tradesCsv = useAction(() => download(`/trades.csv?${query()}`), opts);
  const tradesXlsx = useAction(() => download(`/trades.xlsx?${query()}`), opts);
  const fillsCsv = useAction(() => download(`/fills.csv?${query()}`), opts);
  const fillsXlsx = useAction(() => download(`/fills.xlsx?${query()}`), opts);
  const set = (k: keyof Filters) => (e: { target: { value: string } }) => setF({ ...f, [k]: e.target.value });
  const btn = (a: typeof tradesCsv, label: string) => (
    <button className="secondary" onClick={() => a.run()} disabled={a.busy} aria-busy={a.busy}>
      <BusyLabel state={a.state} busyText={T.downloading}>
        {label}
      </BusyLabel>
    </button>
  );
  return (
    <div className="card">
      <h3>{T.exportTitle}</h3>
      <p className="rep-note" style={{ marginTop: 0, marginBottom: 12 }}>
        {T.exportHint}
      </p>
      <div className="rep-filters">
        <label>
          {T.from}
          <input type="date" value={f.from} onChange={set("from")} />
        </label>
        <label>
          {T.to}
          <input type="date" value={f.to} onChange={set("to")} />
        </label>
        <label>
          {T.account}
          <select value={f.account} onChange={set("account")}>
            <option value="">{T.allAccounts}</option>
            {accounts.map((a) => (
              <option key={a.id} value={a.id}>
                {a.label}
              </option>
            ))}
          </select>
        </label>
        <label>
          {T.symbol}
          <input value={f.inst} placeholder={T.symbolPlaceholder} onChange={set("inst")} />
        </label>
        <label>
          {T.dir}
          <select value={f.dir} onChange={set("dir")}>
            <option value="">{T.all}</option>
            <option value="long">{T.long}</option>
            <option value="short">{T.short}</option>
          </select>
        </label>
        <label>
          {T.outcome}
          <select value={f.outcome} onChange={set("outcome")}>
            <option value="">{T.all}</option>
            <option value="win">{T.win}</option>
            <option value="loss">{T.loss}</option>
          </select>
        </label>
      </div>
      <div className="rep-buttons">
        {btn(tradesCsv, `${T.trades} CSV`)}
        {btn(tradesXlsx, `${T.trades} XLSX`)}
        <span className="sep" />
        {btn(fillsCsv, `${T.fills} CSV`)}
        {btn(fillsXlsx, `${T.fills} XLSX`)}
      </div>
    </div>
  );
}

function YearSummary({ T, lang, years, year, setYear }: { T: T; lang: string; years: Years; year: number; setYear: (y: number) => void }) {
  const toast = useToast();
  const [s, setS] = useState<Summary | null>(null);
  const [err, setErr] = useState("");
  const load = useCallback(
    () =>
      api<Summary>("GET", `${BASE}/tax?year=${year}&tz=${tzOffset()}`).then(
        (v) => {
          setS(v);
          setErr("");
        },
        (e) => setErr(errorText(e)),
      ),
    [year],
  );
  useEffect(() => {
    setS(null);
    void load();
  }, [load]);
  const opts = { onOk: (name: string) => toast.ok(fill(T.downloaded, { name })), onError: (e: unknown) => toast.error(errorText(e)) };
  const csv = useAction(() => download(`/tax.csv?year=${year}&tz=${tzOffset()}&lang=${lang}`), opts);
  const xlsx = useAction(() => download(`/tax.xlsx?year=${year}&tz=${tzOffset()}&lang=${lang}`), opts);
  const row = (l: Line, label?: string) => (
    <>
      <td>{label ?? l.asset}</td>
      <td>{l.trades}</td>
      <td>{l.trades ? pct(l.wins / l.trades) : "—"}</td>
      <td className={tone(l.realised)}>{money(l.realised)}</td>
      <td>{money(l.fees)}</td>
      <td>{money(l.funding)}</td>
      <td className={tone(l.net)}>{money(l.net)}</td>
    </>
  );
  return (
    <>
      <div className="rep-year">
        <label>
          {T.year}
          <select value={year} onChange={(e) => setYear(Number(e.target.value))}>
            {years.years.map((y) => (
              <option key={y.year} value={y.year}>
                {y.year} ({y.trades})
              </option>
            ))}
          </select>
        </label>
        <span className="rep-buttons" style={{ marginTop: 0 }}>
          <button className="secondary" onClick={() => csv.run()} disabled={csv.busy || !s} aria-busy={csv.busy}>
            <BusyLabel state={csv.state}>CSV</BusyLabel>
          </button>
          <button className="secondary" onClick={() => xlsx.run()} disabled={xlsx.busy || !s} aria-busy={xlsx.busy}>
            <BusyLabel state={xlsx.state}>XLSX</BusyLabel>
          </button>
        </span>
      </div>
      {err ? (
        <ErrorState compact title={T.taxFailed} detail={err} onRetry={load} retryLabel={T.retry} />
      ) : !s ? (
        <SkeletonRows rows={4} cols={7} numeric={[1, 2, 3, 4, 5, 6]} />
      ) : (
        <>
          <div className="rep-table-wrap">
            <table className="rep-table">
              <thead>
                <tr>
                  <th>{T.asset}</th>
                  <th>{T.count}</th>
                  <th>{T.winRate}</th>
                  <th>{T.realised}</th>
                  <th>{T.fees}</th>
                  <th>{T.funding}</th>
                  <th>{T.net}</th>
                </tr>
              </thead>
              <tbody>
                {s.assets.map((l) => (
                  <tr key={l.asset}>{row(l)}</tr>
                ))}
              </tbody>
              <tfoot>
                <tr>{row(s.total, T.total)}</tr>
              </tfoot>
            </table>
          </div>
          {Math.abs(s.unattached_funding) >= 0.005 && <p className="rep-note">{fill(T.unattached, { x: money(s.unattached_funding) })}</p>}
          {s.carried > 0 && <p className="rep-note">{fill(T.carried, { n: s.carried })}</p>}
          <p className="rep-note">{fill(T.method, { tz: utc(s.tz_offset_min) })}</p>
          <p className="rep-legal" role="note">
            {T.notAdvice}
          </p>
        </>
      )}
    </>
  );
}

function ReviewCard({ T, lang, year, years }: { T: T; lang: string; year: number; years: Years }) {
  const toast = useToast();
  const on = years.journal.notes || years.journal.plans;
  const open = useAction(
    async () => {
      const path = `${BASE}/review?year=${year}&tz=${tzOffset()}&lang=${lang}`;
      // A tab opened now (before the await) is not blocked as a popup; it gets the page when it is ready.
      const tab = window.open("", "_blank");
      try {
        const res = await fetch(`/api${path}`, { credentials: "same-origin" });
        if (!res.ok) throw new ApiError(res.status, (await res.json().catch(() => ({}))).error ?? `HTTP ${res.status}`);
        const url = URL.createObjectURL(new Blob([await res.text()], { type: "text/html" }));
        if (tab) tab.location.href = url;
        else window.location.href = url;
        setTimeout(() => URL.revokeObjectURL(url), 60_000);
      } catch (e) {
        tab?.close();
        throw e;
      }
    },
    { onError: (e) => toast.error(errorText(e)) },
  );
  return (
    <div className="card">
      <h3>{T.reviewTitle}</h3>
      <div className="rep-review">
        <div>
          <p>{T.reviewHint}</p>
          <p className="rep-note">{on ? T.journalOn : T.journalOff}</p>
        </div>
        <button onClick={() => open.run()} disabled={open.busy} aria-busy={open.busy}>
          <BusyLabel state={open.state}>{fill(T.openReview, { year })}</BusyLabel>
        </button>
      </div>
    </div>
  );
}
