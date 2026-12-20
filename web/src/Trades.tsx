import { Slot } from "@sealpilot/plugin-client/host";
import { Fragment, Suspense, lazy, useEffect, useMemo, useState, type ReactNode } from "react";
import { api, errorText, type Account, type FillView, type TripRow } from "./api";
import { ViewFilters, viewQuery, type View } from "./Dashboard";
import { dateTime, holdText, money, tone, price } from "./format";
import { rich } from "./rich";
import { RuleFlag } from "./RuleFlag";
import { useLang, useT } from "./i18n";
import { formatR, isReviewed, matchOpen, noteId, riskOf, useJournal } from "./journal";
import { Loading, SkeletonRows, useStaggerOnce } from "@sealpilot/ui";
import { usePlugins } from "./plugins/host";
import { ChartSkeleton, LoadError, TradesHeadSkeleton, TradesRowsSkeleton } from "./loading";

/** `#trades/t/<account>/<base>/<dir>/<opened_ms>`: the trade to open (from a "closed" message). */
function tradeFromHash() {
  const m = /^#trades\/t\/(\d+)\/([^/]+)\/(long|short)\/(\d+)$/.exec(window.location.hash);
  return m ? { account_id: Number(m[1]), base: decodeURIComponent(m[2]), dir: m[3], opened_ms: Number(m[4]) } : null;
}
const SYNC_RETRIES = 6;
import { TagStats, useTagLabel } from "./TagStats";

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
  // Notes filter: "", "written", "unwritten", "plan_yes", "plan_no" or "tag:<tag>".
  const [noted, setNoted] = useState("");
  const journal = useJournal();
  const tagLabel = useTagLabel();
  const [sort, setSort] = useState<{ key: SortKey; desc: boolean }>({ key: "closed_ms", desc: true });
  // A long history renders a page at a time; any filter or sort change starts again at the top.
  const [limit, setLimit] = useState(PAGE);
  // The trade whose chart is open (account and key), one at a time.
  const [open, setOpen] = useState<string | null>(null);
  // Working through the trades in view that have no notes yet, one after another.
  const [reviewing, setReviewing] = useState(false);
  // A trade asked for by a link, until it is found (it may need the sync after its close).
  const [wanted, setWanted] = useState(tradeFromHash);
  const [tries, setTries] = useState(0);
  // A link followed while this page is already open.
  useEffect(() => {
    const follow = () => {
      const w = tradeFromHash();
      if (w) {
        setWanted(w);
        setTries(0);
      }
    };
    window.addEventListener("hashchange", follow);
    return () => window.removeEventListener("hashchange", follow);
  }, []);
  useEffect(() => setLimit(PAGE), [view, search, rule, noted, sort]);
  const plugins = usePlugins();
  const [loading, setLoading] = useState(true);
  const [round, setRound] = useState(0);
  useEffect(() => {
    let live = true;
    setLoading(true);
    setErr("");
    api<TripRow[]>("GET", `/trips?${viewQuery(view)}`)
      .then((x) => live && setRows(x), (e) => live && setErr(errorText(e)))
      .finally(() => live && setLoading(false));
    return () => {
      live = false;
    };
  }, [view, tries, round]);
  const stagger = useStaggerOnce(rows !== null);
  const label = (id: number) => accounts.find((a) => a.id === id)?.label ?? "";
  const shown = useMemo(() => {
    const q = search.trim().toUpperCase();
    const notes = journal.notes;
    const matchesNote = (r: TripRow) => {
      const n = notes.get(noteId(r.account_id, r.key));
      if (!noted) return true;
      if (noted === "written") return isReviewed(n);
      if (noted === "unwritten") return !isReviewed(n);
      if (noted === "plan_yes") return n?.plan === true;
      if (noted === "plan_no") return n?.plan === false;
      return !!n?.tags.includes(noted.slice(4));
    };
    // The search box also finds words in a note and tags ("#fomo").
    const searchNote = (r: TripRow) => {
      const n = notes.get(noteId(r.account_id, r.key));
      if (!n) return false;
      const hay = `${n.note} ${n.tags.map((x) => `#${x} #${tagLabel(x)}`).join(" ")}`.toUpperCase();
      return hay.includes(q);
    };
    const out = (rows ?? []).filter(
      (r) =>
        (!q || r.inst.toUpperCase().includes(q) || searchNote(r)) &&
        (rule === "" || (rule === "none" ? r.rules.length === 0 : rule === "any" ? r.rules.length > 0 : r.rules.includes(rule))) &&
        matchesNote(r),
    );
    const val = (r: TripRow) => (sort.key === "hold" ? r.closed_ms - r.opened_ms : r[sort.key]);
    return out.sort((a, b) => (sort.desc ? val(b) - val(a) : val(a) - val(b)));
  }, [rows, search, rule, noted, sort, journal.notes]);
  const rowId = (r: TripRow) => `${r.account_id}-${r.key}`;
  // Open a trade and bring it into view (showing more rows if it is further down).
  const focus = (r: TripRow) => {
    const i = shown.indexOf(r);
    if (i >= limit) setLimit(i + 1 + PAGE - ((i + 1) % PAGE));
    setOpen(rowId(r));
    setTimeout(() => document.getElementById(`trip-${rowId(r)}`)?.scrollIntoView({ block: "start", behavior: "smooth" }), 60);
  };
  // A trade asked for by a link: open it when it is in the list; until then ask again now and then,
  // since a trade appears after the sync that follows its close.
  useEffect(() => {
    if (!wanted || rows === null) return;
    const hit = matchOpen(rows, wanted);
    if (hit) {
      const r = shown.includes(hit) ? hit : null;
      if (!r) {
        setSearch("");
        setRule("");
        setNoted("");
        return;
      }
      focus(r);
      setWanted(null);
      window.history.replaceState(null, "", "#trades");
      return;
    }
    if (tries >= SYNC_RETRIES) return;
    const id = setTimeout(() => setTries((n) => n + 1), 20_000);
    return () => clearTimeout(id);
  }, [wanted, rows, shown]);
  if (err && rows === null)
    return (
      <section className="log">
        <ViewFilters view={view} setView={setView} accounts={accounts} />
        <LoadError error={err} onRetry={() => setRound((n) => n + 1)} />
      </section>
    );
  const first = rows === null;
  const head = (key: SortKey, text: string) => (
    <th className="r sortable" aria-sort={sort.key === key ? (sort.desc ? "descending" : "ascending") : "none"}>
      <button className="link" onClick={() => setSort({ key, desc: sort.key === key ? !sort.desc : true })}>
        {text}
        {sort.key === key ? (sort.desc ? " ↓" : " ↑") : ""}
      </button>
    </th>
  );
  const unwritten = shown.filter((r) => !isReviewed(journal.notes.get(noteId(r.account_id, r.key))));
  /** The next trade without notes after the open one (from the top if none after it). */
  const nextUnwritten = () => {
    const at = shown.findIndex((r) => rowId(r) === open);
    return shown.slice(at + 1).find((r) => unwritten.includes(r)) ?? unwritten.find((r) => rowId(r) !== open) ?? null;
  };
  const total = shown.reduce((s, r) => s + r.net, 0);
  const broken = shown.filter((r) => r.rules.length > 0);
  const brokenNet = broken.reduce((s, r) => s + r.net, 0);
  // Followed the plan or not, as the user marked it: how many and what they made.
  const byPlan = (v: boolean) => {
    const xs = shown.filter((r) => journal.notes.get(noteId(r.account_id, r.key))?.plan === v);
    return { n: xs.length, net: xs.reduce((s, r) => s + r.net, 0) };
  };
  const withR = shown.map((r) => riskOf(r, journal.stopOf(r)?.px)?.r).filter((x): x is number => x != null);
  const sumR = withR.reduce((s, x) => s + x, 0);
  const planYes = byPlan(true);
  const planNo = byPlan(false);
  const usedTags = [...new Set([...journal.shownTags, ...[...journal.notes.values()].flatMap((n) => n.tags)])];
  return (
    <section className={loading && !first ? "log is-refreshing" : "log"}>
      <ViewFilters view={view} setView={setView} accounts={accounts} busy={loading && !first} />
      {err && <p className="error small">{err}</p>}
      {first ? <TradesHeadSkeleton facts={journal.notesOn || !plugins.loaded} /> : (
      <header className="finding">
        <h1>
          {rich(t("find_trades"), { n: <b className="fig">{String(shown.length)}</b>, net: <b className={`fig ${tone(total)}`}>{money(total)}</b> })}{" "}
          {broken.length > 0 &&
            rich(t("find_trades_broken"), { b: <b className="fig">{String(broken.length)}</b>, bnet: <b className={`fig ${tone(brokenNet)}`}>{money(brokenNet)}</b> })}
        </h1>
        <p className="finding-sub">{t("clickForChart")}</p>
      </header>
      )}
      {shown.length > 0 && (
        <dl className="facts quiet journal-facts">
          {journal.notesOn && (
          <div className="fact">
            <dt>{t("factNotes")}</dt>
            <dd>
              {shown.length - unwritten.length}
              <span className="of"> / {shown.length}</span>
            </dd>
            <dd className="fact-sub">
              {unwritten.length > 0 && !reviewing ? (
                <button
                  type="button"
                  className="link inline-link"
                  onClick={() => {
                    setReviewing(true);
                    focus(unwritten[0]);
                  }}
                >
                  {t("reviewStart")}
                </button>
              ) : unwritten.length === 0 ? (
                t("reviewAllDone")
              ) : (
                t("reviewOn")
              )}
            </dd>
          </div>
          )}
          {planYes.n > 0 && (
            <div className="fact">
              <dt>{t("notesPlanYes")}</dt>
              <dd>{money(planYes.net)}</dd>
              <dd className="fact-sub">{t("factTrades", { n: planYes.n })}</dd>
            </div>
          )}
          {planNo.n > 0 && (
            <div className="fact">
              <dt>{t("notesPlanNo")}</dt>
              <dd>{money(planNo.net)}</dd>
              <dd className="fact-sub">{t("factTrades", { n: planNo.n })}</dd>
            </div>
          )}
          {withR.length > 0 && (
            <div className="fact" title={t("factRHint")}>
              <dt>{t("factAvgR")}</dt>
              <dd>{formatR(sumR / withR.length)}</dd>
              <dd className="fact-sub">{t("factRSub", { n: withR.length, sum: formatR(sumR) })}</dd>
            </div>
          )}
        </dl>
      )}
      <TagStats journal={journal} rows={shown} />
      {wanted && <p className="banner">{tries >= SYNC_RETRIES ? t("tradeNotFound") : t("tradeSyncing")}</p>}
      <div className="filters">
        <input type="search" aria-label={t("searchTrades")} placeholder={t(journal.notesOn ? "notesSearch" : "search")} value={search} onChange={(e) => setSearch(e.target.value)} />
        <select aria-label={t("rule")} value={rule} onChange={(e) => setRule(e.target.value)}>
          <option value="">{t("rule")}: —</option>
          <option value="any">{t("anyRule")}</option>
          <option value="none">{t("noRule")}</option>
          {RULES.map((r) => (
            <option key={r} value={r}>
              {t(`h_${r}`)}
            </option>
          ))}
        </select>
        {journal.notesOn && (
        <select value={noted} onChange={(e) => setNoted(e.target.value)} aria-label={t("notesFilter")}>
          <option value="">{t("notesFilter")}: —</option>
          <option value="written">{t("notesWritten")}</option>
          <option value="unwritten">{t("notesUnwritten")}</option>
          <option value="plan_yes">{t("notesPlanYes")}</option>
          <option value="plan_no">{t("notesPlanNo")}</option>
          {usedTags.map((x) => (
            <option key={x} value={`tag:${x}`}>
              #{tagLabel(x)}
            </option>
          ))}
        </select>
        )}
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
          {first ? (
            <Loading as="tbody" label={t("ldTrades")}>
              <TradesRowsSkeleton />
            </Loading>
          ) : (
          <tbody className={stagger}>
            {shown.slice(0, limit).map((r) => {
              const id = `${r.account_id}-${r.key}`;
              const n = journal.notes.get(noteId(r.account_id, r.key));
              return (
              <Fragment key={id}>
              <tr id={`trip-${id}`} className={open === id ? "trip-row open" : "trip-row"} onClick={() => setOpen(open === id ? null : id)} aria-expanded={open === id}>
                <td className="nowrap stacked">
                  {dateTime(r.closed_ms).slice(0, 10)}
                  <span className="sub">{dateTime(r.closed_ms).slice(11)}</span>
                </td>
                <td className="nowrap" title={r.inst}>
                  {r.base} <span className="muted small">{label(r.account_id)}</span>
                  {n?.note.trim() ? (
                    <span className="note-mark" title={n.note.slice(0, 200)} aria-label={t("notesHasNote")}>
                      ✎
                    </span>
                  ) : null}
                  {n && n.tags.length > 0 ? <span className="trip-tags">{n.tags.map((x) => `#${tagLabel(x)}`).join(" ")}</span> : null}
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
                  {price(r.entry_px)}
                  <span className="sub">→ {price(r.exit_px)}</span>
                </td>
                <td className="r">{money(r.notional).replace("+", "")}</td>
                <td className="r">{r.orders ? `${r.adds_loser}/${r.orders}` : "—"}</td>
                <td className="r nowrap">
                  {money(r.fee)}
                  <span className="sub">{money(r.funding)}</span>
                </td>
                <td className={`r strong ${tone(r.net)}`}>
                  {money(r.net)}
                  {(() => {
                    const x = riskOf(r, journal.stopOf(r)?.px)?.r;
                    return x == null ? null : <span className="sub r-sub">{formatR(x)}</span>;
                  })()}
                </td>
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
                      chart={(marks) => (
                        <>
                          <Suspense fallback={<ChartSkeleton />}>
                            <TradeChart trip={r} marks={marks} />
                          </Suspense>
                          {reviewing && (
                            <div className="review-bar" role="status">
                              <span>{unwritten.length > 0 ? t("reviewLeft", { n: unwritten.length }) : t("reviewAllDone")}</span>
                              {nextUnwritten() && (
                                <button type="button" className="secondary" onClick={() => focus(nextUnwritten()!)}>
                                  {t("reviewNext")}
                                </button>
                              )}
                              <button type="button" className="link" onClick={() => setReviewing(false)}>
                                {t("reviewStop")}
                              </button>
                            </div>
                          )}
                          {/* journal.notes's editor sits straight in the cell, where the notes always were. */}
                          <Slot name="trade.panel" filter={(c) => c.key === "notes"} props={{ account: r.account_id, trade: r.key, trip: r }} />
                          <Slot name="trade.panel" className="plugin-sections" filter={(c) => c.key !== "detail" && c.key !== "notes"} props={{ account: r.account_id, trade: r.key, trip: r }} />
                        </>
                      )}
                    />
                  </td>
                </tr>
              )}
              </Fragment>
              );
            })}
          </tbody>
          )}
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

export type FillMark = { ts: number; px: number; side: "buy" | "sell" };

/**
 * One trade's fills, beside them the `trade.panel` contributions keyed "detail" (ai.review's review), and the
 * rest of the row's detail from `chart`, which draws the trade's chart with the fills marked on it.
 */
function TradeDetail({ account, tradeKey, chart }: { account: number; tradeKey: string; chart?: (marks: FillMark[] | undefined) => ReactNode }) {
  const t = useT();
  const [fills, setFills] = useState<FillView[] | null>(null);
  const [err, setErr] = useState("");
  const q = `account=${account}&key=${encodeURIComponent(tradeKey)}`;
  useEffect(() => {
    api<{ fills: FillView[] }>("GET", `/trade/fills?${q}&tz=${-new Date().getTimezoneOffset()}`).then((r) => setFills(r.fills), (e) => setErr(errorText(e)));
  }, [q]);
  const marks = useMemo(() => fills?.map((f) => ({ ts: f.ts, px: f.px, side: f.side === "sell" ? ("sell" as const) : ("buy" as const) })), [fills]);
  return (
    <>
      {chart?.(marks)}
      <div className="trade-detail">
        <div className="fills">
          <h4>{t("fillsTitle")}</h4>
          {fills === null ? (
            err ? null : (
              <Loading label={t("ldFills")}>
                <table>
                  <tbody>
                    <SkeletonRows rows={3} cols={6} numeric={[2, 3, 4, 5]} />
                  </tbody>
                </table>
              </Loading>
            )
          ) : fills.length === 0 ? (
            <p className="muted small">{t("noFills")}</p>
          ) : (
            <table>
              <thead>
                <tr>
                  <th>{t("time")}</th>
                  <th>{t("side")}</th>
                  <th className="r">{t("price")}</th>
                  <th className="r">{t("qty")}</th>
                  <th className="r">{t("fees")}</th>
                  <th className="r">{t("realized")}</th>
                </tr>
              </thead>
              <tbody>
                {fills.map((f, i) => (
                  <tr key={i}>
                    <td className="nowrap">{f.time}</td>
                    <td>
                      {f.side === "sell" ? t("fillSell") : t("fillBuy")}
                      {f.maker ? <span className="muted small"> {t("fillMaker")}</span> : null}
                    </td>
                    <td className="r">{price(f.px, 6)}</td>
                    <td className="r">{f.qty}</td>
                    <td className="r">{money(-Math.abs(f.fee_usd))}</td>
                    <td className="r">{f.realized_usd ? money(f.realized_usd) : "—"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
        <Slot name="trade.panel" filter={(c) => c.key === "detail"} props={{ account, trade: tradeKey }} />
        {err && <p className="error">{err}</p>}
      </div>
    </>
  );
}
