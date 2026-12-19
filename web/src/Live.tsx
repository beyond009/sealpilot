import { Slot } from "@sealpilot/plugin-client/host";
import { Fragment, Suspense, lazy, useEffect, useState } from "react";
import { api, errorText, type Account, type AlertRow, type Channel, type LiveView, type TripRow } from "./api";
import { dateTime, holdText, money, pct, tone, price } from "./format";
import { useLang, useT } from "./i18n";
import { IconBell, IconInsight } from "./icons";
import { rich } from "./rich";
import { FlagGlyph } from "./RuleFlag";
import { alertText } from "./alertText";
import { useEngineState } from "./ruleEngines";
import { matchOpen, planWritten, useJournal } from "./journal";
import { LiveKeyBanners } from "./KeyCheck";

// The chart of a closed trade, for journal.notes's recent closes (slot live.section); the engine loads on demand.
const TradeChart = lazy(() => import("./TradeChart").then((m) => ({ default: m.TradeChart })));
function TripChart({ trip }: { trip: TripRow }) {
  return (
    <Suspense fallback={<p className="muted small">…</p>}>
      <TradeChart trip={trip} />
    </Suspense>
  );
}

/** `#live/plan/<account>/<base>/<dir>/<opened_ms>`: the position whose plan to open (from a message). */
function planFromHash() {
  const m = /^#live\/plan\/(\d+)\/([^/]+)\/(long|short)\/(\d+)$/.exec(window.location.hash);
  return m ? { account_id: Number(m[1]), base: decodeURIComponent(m[2]), dir: m[3], opened_ms: Number(m[4]) } : null;
}

const REFRESH_MS = 10_000;

export function Live({ accounts, onSetupAlerts }: { accounts: Account[]; onSetupAlerts: () => void }) {
  const t = useT();
  const lang = useLang();
  const [v, setV] = useState<LiveView | null>(null);
  const [alerts, setAlerts] = useState<AlertRow[]>([]);
  const [err, setErr] = useState("");
  const [destinations, setDestinations] = useState<number | null>(null);
  // Running rules engines (rules.core by default); none: positions are watched but no rule is checked. Only
  // rules.custom: the built-in rules are off.
  const engines = useEngineState();
  const journal = useJournal();
  // The position whose plan is open (account|key|opened), one at a time.
  const [planOpen, setPlanOpen] = useState<string | null>(null);
  const [wanted, setWanted] = useState(planFromHash);
  useEffect(() => {
    const follow = () => setWanted(planFromHash());
    window.addEventListener("hashchange", follow);
    return () => window.removeEventListener("hashchange", follow);
  }, []);
  useEffect(() => {
    Promise.all([api<Channel[]>("GET", "/channels"), api<unknown[]>("GET", "/push")]).then(
      ([c, d]) => setDestinations(c.filter((x) => x.enabled).length + d.length),
      () => {},
    );
  }, []);
  useEffect(() => {
    const load = () => {
      api<LiveView | null>("GET", "/live").then(setV, (e) => setErr(errorText(e)));
      api<AlertRow[]>("GET", "/alerts").then(setAlerts, () => {});
    };
    load();
    const id = setInterval(load, REFRESH_MS);
    return () => clearInterval(id);
  }, []);
  const label = (id: number) => accounts.find((a) => a.id === id)?.label ?? "";
  const posId = (p: { account: number; key: string; opened_ms: number }) => `${p.account}|${p.key}|${p.opened_ms}`;
  // Coming from an "opened" message: open that position's plan once it is on the page.
  useEffect(() => {
    if (!wanted || !v) return;
    const refs = v.trips.map((p) => ({ account_id: p.account, base: p.base, dir: p.dir, opened_ms: p.opened_ms, p }));
    const hit = matchOpen(refs, wanted);
    if (hit) {
      setPlanOpen(posId(hit.p));
      setTimeout(() => document.getElementById(`plan-${posId(hit.p)}`)?.scrollIntoView({ block: "center" }), 50);
    }
    window.history.replaceState(null, "", "#live");
  }, [wanted, v === null]);

  if (err) return <p className="error">{err}</p>;
  if (!v) return <div className="empty">{t("liveWaiting")}</div>;
  const now = Date.now();
  const total = Object.values(v.day_pnl).reduce((s, x) => s + x, 0);
  return (
    <section className="log">
      {destinations === 0 && (
        <p className="banner">
          <IconBell />
          {t("chNone")}{" "}
          <button className="link" onClick={onSetupAlerts}>
            {t("chSetUp")}
          </button>
        </p>
      )}
      {(engines === "none" || engines === "custom_only") && (
        <p className={`banner warn no-engine ${engines === "custom_only" ? "core-off" : ""}`} role="alert">
          <FlagGlyph size={14} />
          <span>
            {engines === "none" ? (
              <>
                <b>{t("noEngineTitle")}</b> {t("noEngineText")}{" "}
                <a className="link" href="#plugins">
                  {t("noEngineFix")}
                </a>
              </>
            ) : (
              <>
                <b>{t("coreOffTitle")}</b> {t("coreOffText")}{" "}
                <a className="link" href="#plugins">
                  {t("coreOffFix")}
                </a>
              </>
            )}
          </span>
        </p>
      )}
      <LiveKeyBanners accounts={accounts} />
      <Slot name="live.banner" className="plugin-banners" />
      <header className="finding">
        <h1>
          {rich(t("find_live"), { pnl: <b className={`fig ${tone(total)}`}>{money(total)}</b>, limit: <b className="fig">{money(-v.daily_limit)}</b> })}{" "}
          {v.trips.length > 0 ? rich(t("find_live_pos"), { n: <b className="fig">{String(v.trips.length)}</b> }) : t("find_live_flat")}
        </h1>
        {v.daily_limit > 0 && (
          <div className="limit-meter" aria-hidden="true">
            <i style={{ width: `${Math.min(100, (Math.max(0, -total) / v.daily_limit) * 100)}%` }} />
          </div>
        )}
        <p className="finding-sub updated">
          <span className="pulse" aria-hidden="true" />
          {t("liveUpdated", { t: dateTime(v.ts) })}
        </p>
        <Slot name="live.action" className="plugin-actions" />
      </header>
      <dl className="facts">
        {accounts
          .filter((a) => a.id in v.streams)
          .map((a) => (
            <div className="fact" key={a.id}>
              <dt>{a.label}</dt>
              <dd className={tone(v.day_pnl[a.id] ?? 0)}>{v.failed[a.id] ? "—" : money(v.day_pnl[a.id] ?? 0)}</dd>
              <dd className={`fact-sub ${v.failed[a.id] ? "error" : v.streams[a.id] ? "stream-on" : "stream-off"}`}>
                {v.failed[a.id] ? `${t("readFailed")}: ${v.failed[a.id]}` : v.streams[a.id] ? t("streamOn") : t("streamOff")}
              </dd>
            </div>
          ))}
      </dl>

      <div className="log-sec scroll-x">
        <h2>{t("openPositions")}</h2>
        {v.trips.length === 0 ? (
          <p className="muted">{t("noPositions")}</p>
        ) : (
          <table className="reflow">
            <thead>
              <tr>
                <th>{t("inst")}</th>
                <th>{t("dir")}</th>
                <th className="r">{t("size")}</th>
                <th className="r">{t("entry")}</th>
                <th className="r">{t("mark")}</th>
                <th className="r">{t("upl")}</th>
                <th className="r">{t("stopCover")}</th>
                <th className="r">{t("lossAtStop")}</th>
                <th className="r">{t("hold")}</th>
                {journal.plansOn && <th>{t("planCol")}</th>}
              </tr>
            </thead>
            <tbody>
              {v.trips.map((p) => {
                const noStop = p.stop_frac < 0.99;
                const overCap = p.stop_loss > v.max_loss * 1.05;
                const pid = posId(p);
                const hasPlan = planWritten(journal.plans.find((x) => x.account_id === p.account && x.base === p.base && x.dir === p.dir && x.opened_ms === p.opened_ms));
                return (
                  <Fragment key={p.key}>
                  <tr id={`plan-${pid}`}>
                    <td className="nowrap reflow-head">
                      {p.base} <span className="muted small">{label(p.account)}</span>
                    </td>
                    <td className="reflow-head"><span className={`dir-pill dir-${p.dir}`}>{t(p.dir)}</span></td>
                    <td className="r" data-label={t("size")}>{money(p.notional).replace("+", "")}</td>
                    <td className="r" data-label={t("entry")}>{price(p.entry)}</td>
                    <td className="r" data-label={t("mark")}>{price(p.mark)}</td>
                    <td className={`r strong ${tone(p.upl)}`} data-label={t("upl")}>{money(p.upl)}</td>
                    <td className="r" data-label={t("stopCover")}>{noStop ? <span className="chip warn">{p.stop_frac === 0 ? t("noStopShort") : pct(p.stop_frac)}</span> : pct(p.stop_frac)}</td>
                    <td className="r" data-label={t("lossAtStop")}>{overCap ? <span className="chip warn">{money(-p.stop_loss)}</span> : p.stop_frac > 0 ? money(-p.stop_loss) : "—"}</td>
                    <td className="r nowrap" data-label={t("hold")}>{holdText(now - p.opened_ms, lang)}</td>
                    {journal.plansOn && (
                    <td className="nowrap" data-label={t("planCol")}>
                      <button type="button" className={hasPlan ? "link" : "link plan-missing"} aria-expanded={planOpen === pid} onClick={() => setPlanOpen(planOpen === pid ? null : pid)}>
                        {hasPlan ? t("planEdit") : t("planWrite")}
                      </button>
                    </td>
                    )}
                  </tr>
                  {planOpen === pid && journal.plansOn && (
                    <tr className="detail-row">
                      <td colSpan={10}>
                        <Slot name="live.position" props={{ pos: p, maxLoss: v.max_loss }} />
                      </td>
                    </tr>
                  )}
                  </Fragment>
                );
              })}
            </tbody>
          </table>
        )}
      </div>

      <Slot name="live.section" props={{ label, Chart: TripChart }} />

      <div className="log-sec scroll-x">
        <h2>{t("openOrders")}</h2>
        {v.orders.length === 0 ? (
          <p className="muted">{t("noOrders")}</p>
        ) : (
          <table className="reflow">
            <thead>
              <tr>
                <th>{t("inst")}</th>
                <th>{t("dir")}</th>
                <th>{t("type")}</th>
                <th className="r">{t("price")}</th>
                <th className="r">{t("qty")}</th>
              </tr>
            </thead>
            <tbody>
              {v.orders.map((o) => (
                <tr key={`${o.account}-${o.id}`}>
                  <td className="nowrap reflow-head">
                    {o.inst} <span className="muted small">{label(o.account)}</span>
                  </td>
                  <td className="nowrap reflow-head">
                    {o.side}
                    {o.reduce_only && <span className="muted small"> · {t("reduceOnly")}</span>}
                  </td>
                  <td data-label={t("type")}>{o.kind}</td>
                  <td className="r" data-label={t("price")}>{o.px ? price(o.px, 6) : "—"}</td>
                  <td className="r" data-label={t("qty")}>{o.qty}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>

      <div className="log-sec">
        <h2>{t("recentAlerts")}</h2>
        {alerts.length === 0 ? (
          <p className="muted">{t("noAlerts")}</p>
        ) : (
          <ul className="alerts">
            {alerts.map((a) => (
              <li key={a.id}>
                <span className="alert-icon">
                  <FlagGlyph size={14} />
                </span>
                <div>
                  <p>{(a.msg_key && a.params && alertText(a.msg_key, a.params, lang)) || a.text}</p>
                  {a.advice && (
                    <div className="advice">
                      <IconInsight />
                      <span>{a.advice}</span>
                    </div>
                  )}
                  <time>{dateTime(a.ts)}</time>
                </div>
              </li>
            ))}
          </ul>
        )}
      </div>
    </section>
  );
}
