import { Slot } from "@sealpilot/plugin-client/host";
import { Fragment, Suspense, lazy, useEffect, useRef, useState } from "react";
import { api, errorText, type Account, type AlertRow, type Channel, type LiveStreamMsg, type LiveView, type TripRisk, type TripRow } from "./api";
import { dateTime, dateTimeSec, holdText, money, pct, tone, price } from "./format";
import { adverseDistPct, applyMarksDelta, impliedStopPx, mergeAlert, priceMovePct } from "./liveStream";
import { useLang, useT } from "./i18n";
import { IconBell, IconInsight } from "./icons";
import { rich } from "./rich";
import { FlagGlyph } from "./RuleFlag";
import { alertText } from "./alertText";
import { Flash, Refreshing, useActivity, useStaggerOnce } from "@sealpilot/ui";
import { usePlugins } from "./plugins/host";
import { ChartSkeleton, LiveSkeleton, LoadError } from "./loading";
import { useEngineState } from "./ruleEngines";
import { matchOpen, planWritten, useJournal } from "./journal";
import { LiveKeyBanners } from "./KeyCheck";
import { PullToRefresh, useOffline } from "./Pwa";
import { offlineTime } from "./pwa/offline";

/** A Deribit option (BTC-26DEC26-100000-C): shown read-only, it has no place in the trade history yet. */
const isOption = (inst: string) => /^[A-Z]+-\d{1,2}[A-Z]{3}\d{2}-\d+(?:d\d+)?-[CP]$/.test(inst);

// The chart of a closed trade, for journal.notes's recent closes (slot live.section); the engine loads on demand.
const TradeChart = lazy(() => import("./TradeChart").then((m) => ({ default: m.TradeChart })));
function TripChart({ trip }: { trip: TripRow }) {
  return (
    <Suspense fallback={<ChartSkeleton />}>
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

const BANNERS_KEY = "sealpilot.liveBanners";

/**
 * The live.banner slot. Its height is remembered for the tab: on the next visit that space is held for the first
 * seconds (while the banners fetch what they show), so a banner that comes back does not push the page down.
 */
function LiveBanners({ waiting = false }: { waiting?: boolean }) {
  const box = useRef<HTMLDivElement>(null);
  const [hold, setHold] = useState(() => Number(sessionStorage.getItem(BANNERS_KEY)) || 0);
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      const h = Math.round(el.firstElementChild?.getBoundingClientRect().height ?? 0);
      if (h > 0) {
        sessionStorage.setItem(BANNERS_KEY, String(h));
        setHold(0);
      }
    });
    ro.observe(el);
    const t = setTimeout(() => {
      // Nothing to show this time: forget the held space (it goes on the next visit).
      if (!(el.firstElementChild?.getBoundingClientRect().height ?? 0)) sessionStorage.removeItem(BANNERS_KEY);
      setHold(0);
    }, 4000);
    return () => {
      ro.disconnect();
      clearTimeout(t);
    };
  }, []);
  return (
    // While the page waits, the banners are mounted (so they fetch) but out of the flow: they appear together
    // with the page instead of pushing its placeholder down.
    <div ref={box} className={waiting ? "live-banners live-banners-wait" : "live-banners"} style={hold && !waiting ? { minHeight: hold } : undefined}>
      <Slot name="live.banner" className="plugin-banners" />
    </div>
  );
}

export function Live({ accounts, onSetupAlerts }: { accounts: Account[]; onSetupAlerts: () => void }) {
  const t = useT();
  const offline = useOffline();
  const lang = useLang();
  // undefined: the first answer has not come; null: the monitor has nothing yet.
  const [v, setV] = useState<LiveView | null | undefined>(undefined);
  const [refreshing, setRefreshing] = useState(false);
  const [round, setRound] = useState(0);
  const [sseLive, setSseLive] = useState(false);
  const [risks, setRisks] = useState<Record<string, TripRisk>>({});
  const [now, setNow] = useState(() => Date.now());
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
  const loadSnapshot = () => {
    setRefreshing(true);
    return Promise.all([
      api<LiveView | null>("GET", "/live").then(
        (x) => {
          setV(x);
          setErr("");
        },
        (e) => setErr(errorText(e)),
      ),
      api<AlertRow[]>("GET", "/alerts").then(setAlerts, () => {}),
    ]).finally(() => setRefreshing(false));
  };
  useEffect(() => {
    void loadSnapshot();
  }, [round]);
  // Live SSE stream (skipped in demo mode or when EventSource is unavailable). Connects only while visible.
  useEffect(() => {
    if (import.meta.env.VITE_DEMO === "1" || typeof EventSource === "undefined") return;
    let es: EventSource | null = null;
    const close = () => {
      if (es) {
        es.close();
        es = null;
      }
      setSseLive(false);
    };
    const open = () => {
      if (es || document.visibilityState !== "visible") return;
      es = new EventSource("/api/live/stream");
      es.onopen = () => setSseLive(true);
      es.onmessage = (ev) => {
        try {
          const msg = JSON.parse(ev.data) as LiveStreamMsg;
          setSseLive(true);
          if (msg.type === "snapshot") {
            setV(msg.view);
            setRisks(msg.risk ?? {});
            setErr("");
          } else if (msg.type === "marks") {
            setV((prev) => applyMarksDelta(prev, msg.ts, msg.updates));
          } else if (msg.type === "alert") {
            setAlerts((prev) => mergeAlert(prev, msg.alert));
          }
        } catch {
          // Ignore malformed keepalive or proxy noise.
        }
      };
      es.onerror = () => {
        setSseLive(false);
      };
    };
    const onVis = () => {
      if (document.visibilityState === "visible") {
        open();
        api<AlertRow[]>("GET", "/alerts").then(setAlerts, () => {});
      } else {
        close();
      }
    };
    const onOnline = () => {
      close();
      open();
      api<AlertRow[]>("GET", "/alerts").then(setAlerts, () => {});
    };
    open();
    document.addEventListener("visibilitychange", onVis);
    window.addEventListener("online", onOnline);
    return () => {
      document.removeEventListener("visibilitychange", onVis);
      window.removeEventListener("online", onOnline);
      close();
    };
  }, []);
  // Fallback polling only while SSE is unavailable (demo mode, offline, or reconnecting).
  useEffect(() => {
    if (sseLive) return;
    const id = setInterval(() => void loadSnapshot(), REFRESH_MS);
    return () => clearInterval(id);
  }, [sseLive, round]);
  // Tick holding duration every second while positions are open and tab is visible.
  const hasTrips = !!v && v.trips.length > 0;
  useEffect(() => {
    if (!hasTrips) return;
    setNow(Date.now());
    const id = setInterval(() => {
      if (document.visibilityState === "visible") setNow(Date.now());
    }, 1000);
    return () => clearInterval(id);
  }, [hasTrips]);
  // The first view waits, briefly, for the requests the page's plugins started with it (a banner deciding whether
  // to show): it then appears whole, rather than being pushed down a moment later. At most 2.5 s after /live;
  // with an ordinary server that is a few tens of milliseconds.
  const plugins = usePlugins();
  const idle = useActivity() === 0;
  const [revealed, setRevealed] = useState(false);
  const arrived = useRef(0);
  if (v !== undefined && !arrived.current) arrived.current = Date.now();
  useEffect(() => {
    if (revealed || v === undefined) return;
    const left = Math.max(0, 2500 - (Date.now() - arrived.current));
    const t = setTimeout(() => setRevealed(true), plugins.loaded && idle ? Math.min(80, left) : left);
    return () => clearTimeout(t);
  }, [revealed, v, plugins.loaded, idle]);
  const stagger = useStaggerOnce(!!v && revealed);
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
  }, [wanted, !v]);
  // "#live/alerts" (a tapped alert notification): the alert log, once the page is on screen.
  const [toAlerts, setToAlerts] = useState(() => window.location.hash === "#live/alerts");
  useEffect(() => {
    const follow = () => window.location.hash === "#live/alerts" && setToAlerts(true);
    window.addEventListener("hashchange", follow);
    return () => window.removeEventListener("hashchange", follow);
  }, []);
  useEffect(() => {
    if (!toAlerts || !v || !revealed) return;
    const el = document.getElementById("live-alerts");
    el?.scrollIntoView({ block: "start", behavior: window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
    el?.classList.add("arrived");
    window.history.replaceState(null, "", "#live");
    setToAlerts(false);
  }, [toAlerts, !v, revealed]);

  // A failed first load blanks nothing: it says so, with a retry. A failed refresh keeps the last view.
  // The plugins' banners (ai.mind's "rough moment") are mounted, hidden, with the skeleton already, so their own
  // requests run alongside /live and they are in place when the page appears instead of pushing it down afterwards.
  if (v === undefined || !revealed)
    return err && v === undefined ? (
      <LoadError error={err} onRetry={() => setRound((n) => n + 1)} />
    ) : (
      <section className="log">
        <LiveBanners key="banners" waiting />
        <LiveSkeleton />
      </section>
    );
  if (!v) return <div className="empty">{t("liveWaiting")}</div>;
  const total = Object.values(v.day_pnl).reduce((s, x) => s + x, 0);
  const totalUpl = v.trips.reduce((s, p) => s + p.upl, 0);
  const netDay = total + totalUpl;
  const realizedPct = v.daily_limit > 0 ? Math.min(100, (Math.max(0, -total) / v.daily_limit) * 100) : 0;
  const projPct = v.daily_limit > 0 && netDay < total ? Math.min(100, (Math.max(0, -netDay) / v.daily_limit) * 100) : 0;
  const isDemo = import.meta.env.VITE_DEMO === "1";
  return (
    <PullToRefresh
      onRefresh={() => {
        if (import.meta.env.VITE_DEMO !== "1") void api("POST", "/live/refresh").catch(() => {});
        setRound((n) => n + 1);
      }}
      busy={refreshing}
    >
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
      <LiveBanners key="banners" />
      <header className="finding">
        <h1>
          {rich(t("find_live"), { pnl: <b className={`fig ${tone(total)}`}><Flash value={total}>{money(total)}</Flash></b>, limit: <b className="fig">{money(-v.daily_limit)}</b> })}{" "}
          {v.trips.length > 0 ? rich(t("find_live_pos"), { n: <b className="fig">{String(v.trips.length)}</b> }) : t("find_live_flat")}
        </h1>
        {v.trips.length > 0 && (
          <p className="live-upl-line">
            <span>
              {t("liveUplTotal")}{" "}
              <b className={`fig ${tone(totalUpl)}`}><Flash value={totalUpl}>{money(totalUpl)}</Flash></b>
            </span>
            <span className="muted">·</span>
            <span>
              {t("liveNetDay")}{" "}
              <b className={`fig ${tone(netDay)}`}><Flash value={netDay}>{money(netDay)}</Flash></b>
            </span>
          </p>
        )}
        {v.daily_limit > 0 && (
          <div className="limit-meter" aria-hidden="true">
            {projPct > realizedPct && <i className="limit-meter-proj" style={{ width: `${projPct}%` }} />}
            <i style={{ width: `${realizedPct}%` }} />
          </div>
        )}
        <p className="finding-sub updated">
          {!offline.offline && (
            <span
              className={sseLive || isDemo ? "pulse" : "pulse pulse-poll"}
              aria-hidden="true"
            />
          )}
          {!offline.offline && !isDemo && (
            <span className={sseLive ? "sse-label sse-on" : "sse-label sse-poll"}>
              {sseLive ? t("liveSseOn") : t("liveSsePoll")}
            </span>
          )}
          {t("liveUpdated", { t: dateTimeSec(v.ts) })}
          <Refreshing active={refreshing} label={t("ldRefreshing")} />
          {err && <span className="error small">{err}</span>}
        </p>
        <Slot name="live.action" className="plugin-actions" />
      </header>
      <dl className={`facts ${stagger}`}>
        {accounts
          .filter((a) => a.id in v.streams)
          .map((a) => {
            const accTrips = v.trips.filter((p) => p.account === a.id);
            const accUpl = accTrips.reduce((s, p) => s + p.upl, 0);
            return (
            <div className="fact" key={a.id}>
              <dt>{a.label}</dt>
              <dd className={tone(v.day_pnl[a.id] ?? 0)}>{v.failed[a.id] ? "—" : <Flash value={v.day_pnl[a.id] ?? 0}>{money(v.day_pnl[a.id] ?? 0)}</Flash>}</dd>
              {accTrips.length > 0 && !v.failed[a.id] && (
                <dd className="fact-upl">
                  {t("liveAccUpl")}{" "}
                  <span className={tone(accUpl)}><Flash value={accUpl}>{money(accUpl)}</Flash></span>
                </dd>
              )}
              {/* From this device's offline copy, the server's stream state is as old as the data: say offline instead. */}
              <dd className={`fact-sub ${v.failed[a.id] ? "error" : offline.offline ? "stream-offline" : v.streams[a.id] || v.polled?.includes(a.id) ? "stream-on" : "stream-off"}`}>
                {v.failed[a.id]
                  ? `${t("readFailed")}: ${v.failed[a.id]}`
                  : offline.offline
                    ? offline.since
                      ? t("streamOfflineFrom", { t: offlineTime(offline.since) })
                      : t("streamOffline")
                    : v.polled?.includes(a.id)
                      ? t("streamPolled")
                      : v.streams[a.id]
                        ? t("streamOn")
                        : t("streamOff")}
              </dd>
            </div>
            );
          })}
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
                const option = isOption(p.inst);
                const risk = risks[p.key];
                const stopPx = option ? null : impliedStopPx(p, risk);
                const stopDist = option ? null : adverseDistPct(p.dir, p.mark, stopPx);
                const liqDist = option ? null : adverseDistPct(p.dir, p.mark, risk?.liq_px);
                const move = option ? null : priceMovePct(p.dir, p.entry, p.mark);
                const liqCls = liqDist != null ? (liqDist < 0.03 ? "risk-danger" : liqDist < 0.08 ? "risk-warn" : "") : "";
                const stopCls = stopDist != null ? (stopDist < 0.005 ? "risk-danger" : stopDist < 0.015 ? "risk-warn" : "") : "";
                return (
                  <Fragment key={p.key}>
                  <tr id={`plan-${pid}`}>
                    <td className="nowrap reflow-head">
                      {option ? (
                        // An option's name is long: its tag and account go on a second line so the table keeps its width.
                        <>
                          {p.inst}
                          <span className="opt-sub">
                            <span className="pill pill-muted">{t("optionReadOnly")}</span> <span className="muted small">{label(p.account)}</span>
                          </span>
                        </>
                      ) : (
                        <>
                          {p.base} <span className="muted small">{label(p.account)}</span>
                        </>
                      )}
                    </td>
                    <td className="reflow-head"><span className={`dir-pill dir-${p.dir}`}>{t(p.dir)}</span></td>
                    <td className="r" data-label={t("size")}>{money(p.notional).replace("+", "")}</td>
                    <td className="r" data-label={t("entry")}>{price(p.entry)}</td>
                    <td className="r" data-label={t("mark")}>
                      <Flash value={p.mark} className="flash-quiet">{price(p.mark)}</Flash>
                      {liqDist != null && (
                        <span className={`pos-sub ${liqCls}`}>{t("distLiq", { v: pct(liqDist) })}</span>
                      )}
                    </td>
                    <td className={`r strong ${tone(p.upl)}`} data-label={t("upl")}>
                      <Flash value={p.upl}>{money(p.upl)}</Flash>
                      {move != null && (
                        <span className={`pos-sub ${tone(move)}`}>{`${move > 0 ? "+" : move < 0 ? "−" : ""}${pct(Math.abs(move))}`}</span>
                      )}
                    </td>
                    <td className="r" data-label={t("stopCover")}>{noStop ? <span className="chip warn">{p.stop_frac === 0 ? t("noStopShort") : pct(p.stop_frac)}</span> : pct(p.stop_frac)}</td>
                    <td className="r" data-label={t("lossAtStop")}>
                      {overCap ? <span className="chip warn">{money(-p.stop_loss)}</span> : p.stop_frac > 0 ? money(-p.stop_loss) : "—"}
                      {stopDist != null && (
                        <span className={`pos-sub ${stopCls}`}>{t("distStop", { v: pct(stopDist) })}</span>
                      )}
                    </td>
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

      <div className="log-sec" id="live-alerts">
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
    </PullToRefresh>
  );
}
