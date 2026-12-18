import { useEffect, useState } from "react";
import { api, errorText, type Account, type AlertRow, type Channel, type LiveView } from "./api";
import { dateTime, holdText, money, pct, tone } from "./format";
import { useLang, useT } from "./i18n";
import { IconBell } from "./icons";

const REFRESH_MS = 10_000;

export function Live({ accounts, onSetupAlerts }: { accounts: Account[]; onSetupAlerts: () => void }) {
  const t = useT();
  const lang = useLang();
  const [v, setV] = useState<LiveView | null>(null);
  const [alerts, setAlerts] = useState<AlertRow[]>([]);
  const [err, setErr] = useState("");
  const [destinations, setDestinations] = useState<number | null>(null);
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
  if (err) return <p className="error">{err}</p>;
  if (!v) return <div className="empty">{t("liveWaiting")}</div>;
  const now = Date.now();
  const total = Object.values(v.day_pnl).reduce((s, x) => s + x, 0);
  return (
    <section>
      {destinations === 0 && (
        <p className="banner">
          <IconBell />
          {t("chNone")}{" "}
          <button className="link" onClick={onSetupAlerts}>
            {t("chSetUp")}
          </button>
        </p>
      )}
      <p className="updated">
        <span className="pulse" aria-hidden="true" />
        {t("liveUpdated", { t: dateTime(v.ts) })}
      </p>
      <div className="kpis">
        <div className="kpi hero">
          <div className="kpi-label">{t("todayRealized")}</div>
          <div className={`kpi-value ${tone(total)}`}>{money(total)}</div>
          <div className="kpi-sub">{t("ofLimit", { v: money(-v.daily_limit) })}</div>
          {v.daily_limit > 0 && (
            <div className="limit-meter" aria-hidden="true">
              <i style={{ width: `${Math.min(100, (Math.max(0, -total) / v.daily_limit) * 100)}%` }} />
            </div>
          )}
        </div>
        {accounts
          .filter((a) => a.id in v.streams)
          .map((a) => (
            <div className="kpi" key={a.id}>
              <div className="kpi-label">{a.label}</div>
              <div className={`kpi-value ${tone(v.day_pnl[a.id] ?? 0)}`}>{v.failed[a.id] ? "—" : money(v.day_pnl[a.id] ?? 0)}</div>
              <div className={`kpi-sub ${v.failed[a.id] ? "error" : v.streams[a.id] ? "stream-on" : "stream-off"}`}>
                {v.failed[a.id] ? `${t("readFailed")}: ${v.failed[a.id]}` : v.streams[a.id] ? `● ${t("streamOn")}` : `○ ${t("streamOff")}`}
              </div>
            </div>
          ))}
      </div>

      <div className="card scroll">
        <h3>{t("openPositions")}</h3>
        {v.trips.length === 0 ? (
          <p className="muted">{t("noPositions")}</p>
        ) : (
          <table>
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
              </tr>
            </thead>
            <tbody>
              {v.trips.map((p) => {
                const noStop = p.stop_frac < 0.99;
                const overCap = p.stop_loss > v.max_loss * 1.05;
                return (
                  <tr key={p.key}>
                    <td className="nowrap">
                      {p.base} <span className="muted small">{label(p.account)}</span>
                    </td>
                    <td><span className={`dir-pill dir-${p.dir}`}>{t(p.dir)}</span></td>
                    <td className="r">{money(p.notional).replace("+", "")}</td>
                    <td className="r">{p.entry.toPrecision(5)}</td>
                    <td className="r">{p.mark.toPrecision(5)}</td>
                    <td className={`r strong ${tone(p.upl)}`}>{money(p.upl)}</td>
                    <td className="r">{noStop ? <span className="chip warn">{p.stop_frac === 0 ? t("noStopShort") : pct(p.stop_frac)}</span> : pct(p.stop_frac)}</td>
                    <td className="r">{overCap ? <span className="chip warn">{money(-p.stop_loss)}</span> : p.stop_frac > 0 ? money(-p.stop_loss) : "—"}</td>
                    <td className="r nowrap">{holdText(now - p.opened_ms, lang)}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
      </div>

      <div className="card scroll">
        <h3>{t("openOrders")}</h3>
        {v.orders.length === 0 ? (
          <p className="muted">{t("noOrders")}</p>
        ) : (
          <table>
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
                  <td className="nowrap">
                    {o.inst} <span className="muted small">{label(o.account)}</span>
                  </td>
                  <td>
                    {o.side}
                    {o.reduce_only && <span className="muted small"> · {t("reduceOnly")}</span>}
                  </td>
                  <td>{o.kind}</td>
                  <td className="r">{o.px ? o.px.toPrecision(6) : "—"}</td>
                  <td className="r">{o.qty}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>

      <div className="card">
        <h3>{t("recentAlerts")}</h3>
        {alerts.length === 0 ? (
          <p className="muted">{t("noAlerts")}</p>
        ) : (
          <ul className="alerts">
            {alerts.map((a) => (
              <li key={a.id}>
                <span className="alert-icon">
                  <IconBell />
                </span>
                <div>
                  <p>{a.text}</p>
                  {a.advice && <div className="advice">💡 {a.advice}</div>}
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
