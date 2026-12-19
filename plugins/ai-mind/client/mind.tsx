// The state-of-mind tab (心态) of ai.mind: the calm-down card and chat, the daily check-in, how each state went,
// and the iPhone Health connection (the plugin's own /api/p/ai.mind/health, which reaches the health provider
// through the kernel with read:health and write:health; read here to prefill sleep).
import { useT } from "@sealpilot/plugin-client";
import { useEffect, useState } from "react";
import { Chat } from "../../ai-all/client/chat";
import { api, dateTime, errorText, money } from "../../ai-all/client/kit";
import "./mind.css";

export const CALM_KEY = "sealpilot.calm";
/** Set by the Live page's banner: open the calm-down chat. */
export const CALM_OPEN = "sealpilot.calmOpen";

type Checkin = { day?: number; ts?: number; mood: number; sleep: number; stress: number; tags: string[]; note: string };
type MindGroup = { by: "sleep" | "stress" | "mood" | "tag" | "sleep_hours" | "hrv" | "resting_hr"; group: string; days: number; avg_net_per_day: number; trades_per_day: number; rule_break_share: number; enough: boolean };
type HealthDay = { day: number; date?: string; ts: number; sleep_min: number | null; hrv_ms: number | null; resting_hr: number | null; steps: number | null };
type HealthView = { token_set: boolean; last_at: number | null; last_raw: string | null; last_parsed: Record<string, unknown> | null; days: HealthDay[]; app_url: string | null };
export type MindView = {
  today: Checkin | null;
  health_today: HealthDay | null;
  recent: Checkin[];
  insights: { checkin_days: number; health_days: number; all_checkin_days: { avg_net_per_day: number }; groups: MindGroup[] };
  today_facts: { closed_today: number; net_today: number; losing_streak_now: number };
  preset_tags: string[];
};

function Scale({ label, low, high, value, onChange }: { label: string; low: string; high: string; value: number; onChange: (v: number) => void }) {
  return (
    <div className="scale">
      <span className="scale-label">{label}</span>
      <div className="scale-row" role="radiogroup" aria-label={label}>
        <span className="muted small">{low}</span>
        {[1, 2, 3, 4, 5].map((n) => (
          <button key={n} type="button" role="radio" aria-checked={value === n} className={value === n ? "on" : ""} onClick={() => onChange(n)}>
            {n}
          </button>
        ))}
        <span className="muted small">{high}</span>
      </div>
    </div>
  );
}

/** Hours slept → a 1–5 sleep score for the check-in (it stays editable). */
function sleepScore(min: number) {
  const h = min / 60;
  return h < 5 ? 1 : h < 6 ? 2 : h < 7 ? 3 : h < 8 ? 4 : 5;
}

function CopyField({ value }: { value: string }) {
  const t = useT();
  const [done, setDone] = useState(false);
  return (
    <div className="copy-field">
      <code>{value}</code>
      <button
        type="button"
        className="link"
        onClick={() =>
          navigator.clipboard?.writeText(value).then(() => {
            setDone(true);
            setTimeout(() => setDone(false), 1500);
          })
        }
      >
        {done ? t("aiCopied") : t("aiCopy")}
      </button>
    </div>
  );
}

function HealthCard({ onChange }: { onChange: () => void }) {
  const t = useT();
  const [h, setH] = useState<HealthView | null>(null);
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const load = () => api<HealthView>("GET", "/p/ai.mind/health").then(setH, (e) => setErr(errorText(e)));
  useEffect(() => {
    load();
  }, []);
  const connect = async () => {
    if (h?.token_set && !confirm(t("healthReplaceConfirm"))) return;
    setBusy(true);
    try {
      const r = await api<{ token: string }>("POST", "/p/ai.mind/health/token");
      setToken(r.token);
      await load();
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const disconnect = async () => {
    const wipe = confirm(t("healthDeleteDataConfirm"));
    setBusy(true);
    try {
      await api("DELETE", `/p/ai.mind/health/token${wipe ? "?data=1" : ""}`);
      setToken("");
      await load();
      onChange();
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  if (!h) return err ? <p className="error">{err}</p> : null;
  const origin = (h.app_url ?? window.location.origin).replace(/\/$/, "");
  const url = `${origin}/hook/health/${token || "sph_…"}`;
  const p = h.last_parsed as { sleep_min?: number | null; hrv_ms?: number | null; resting_hr?: number | null; steps?: number | null; dropped?: string[] } | null;
  const fmt = (x: number | null | undefined, unit: string, d = 0) => (x == null ? "—" : `${x.toFixed(d)} ${unit}`);
  return (
    <div className="card health">
      <div className="row-between">
        <h3>{t("healthTitle")}</h3>
        <span className={h.token_set ? "chip ok" : "chip"}>{h.token_set ? (h.last_at ? t("healthLast", { time: dateTime(h.last_at) }) : t("healthWaiting")) : t("healthOff")}</span>
      </div>
      <p className="muted small">{t("healthWhy")}</p>
      {(!h.token_set || token) && (
        <>
          {!token ? (
            <div className="inline">
              <button onClick={connect} disabled={busy}>
                {t("healthConnect")}
              </button>
            </div>
          ) : (
            <div className="health-setup">
              <p className="small">{t("healthUrlOnce")}</p>
              <CopyField value={url} />
              <ol className="small">
                <li>{t("healthStep1")}</li>
                <li>{t("healthStep2")}</li>
                <li>{t("healthStep3")}</li>
                <li>{t("healthStep4")}</li>
                <li>{t("healthStep5")}</li>
                <li>{t("healthStep6")}</li>
                <li>{t("healthStep7")}</li>
              </ol>
              <p className="muted small">{t("healthPrivacy")}</p>
            </div>
          )}
        </>
      )}
      {h.token_set && p && (
        <div className="health-last">
          <span className="muted small">{t("healthLastRead")}</span>
          <div className="health-figs">
            <span>
              {t("healthSleep")} <b>{p.sleep_min == null ? "—" : `${(p.sleep_min / 60).toFixed(1)} h`}</b>
            </span>
            <span>
              HRV <b>{fmt(p.hrv_ms, "ms")}</b>
            </span>
            <span>
              {t("healthRhr")} <b>{fmt(p.resting_hr, "bpm")}</b>
            </span>
            <span>
              {t("healthSteps")} <b>{p.steps == null ? "—" : Math.round(p.steps).toLocaleString()}</b>
            </span>
          </div>
          {p.dropped && p.dropped.length > 0 && <p className="warn small">{t("healthDropped", { list: p.dropped.join("; ") })}</p>}
          {h.last_raw && (
            <details>
              <summary className="muted small">{t("healthRaw")}</summary>
              <pre className="md-code small">{h.last_raw}</pre>
            </details>
          )}
        </div>
      )}
      {h.token_set && h.days.length > 1 && (
        <div className="table-wrap">
          <table className="mind-table">
            <thead>
              <tr>
                <th>{t("healthDate")}</th>
                <th className="r">{t("healthSleep")}</th>
                <th className="r">HRV</th>
                <th className="r">{t("healthRhr")}</th>
                <th className="r">{t("healthSteps")}</th>
              </tr>
            </thead>
            <tbody>
              {h.days.slice(0, 7).map((d) => (
                <tr key={d.day}>
                  <td>{d.date}</td>
                  <td className="r">{d.sleep_min == null ? "—" : (d.sleep_min / 60).toFixed(1)}</td>
                  <td className="r">{d.hrv_ms ?? "—"}</td>
                  <td className="r">{d.resting_hr ?? "—"}</td>
                  <td className="r">{d.steps == null ? "—" : Math.round(d.steps).toLocaleString()}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {h.token_set && (
        <div className="inline">
          {!token && (
            <button className="link" onClick={connect} disabled={busy}>
              {t("healthNewUrl")}
            </button>
          )}
          <button className="link danger" onClick={disconnect} disabled={busy}>
            {t("healthDisconnect")}
          </button>
        </div>
      )}
      {err && <p className="error">{err}</p>}
    </div>
  );
}

export function Mind() {
  const t = useT();
  const [v, setV] = useState<MindView | null>(null);
  const [c, setC] = useState<Checkin>({ mood: 3, sleep: 3, stress: 3, tags: [], note: "" });
  const [extra, setExtra] = useState("");
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [calm, setCalm] = useState(() => {
    // The calm banner on the Live page opens the chat.
    const asked = sessionStorage.getItem(CALM_OPEN) === "1";
    sessionStorage.removeItem(CALM_OPEN);
    return asked || (!!localStorage.getItem(CALM_KEY) && localStorage.getItem(CALM_KEY) !== "[]");
  });
  const load = () =>
    api<MindView>("GET", "/p/ai.mind/mind").then(
      (r) => {
        setV(r);
        if (r.today) setC(r.today);
        else if (r.health_today?.sleep_min != null) setC((c) => ({ ...c, sleep: sleepScore(r.health_today!.sleep_min!) }));
      },
      (e) => setMsg({ ok: false, text: errorText(e) }),
    );
  useEffect(() => {
    load();
  }, []);
  const tagName = (x: string) => {
    const k = `mindTag_${x}`;
    const n = t(k);
    return n === k ? x : n;
  };
  const toggle = (x: string) => setC({ ...c, tags: c.tags.includes(x) ? c.tags.filter((y) => y !== x) : [...c.tags, x] });
  const save = async () => {
    setBusy(true);
    setMsg(null);
    try {
      await api("PUT", "/p/ai.mind/checkin", c);
      setMsg({ ok: true, text: t("mindSaved") });
      await load();
    } catch (e) {
      setMsg({ ok: false, text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  if (!v) return msg ? <p className="error">{msg.text}</p> : null;
  const f = v.today_facts;
  const rough = f.losing_streak_now >= 3 || f.net_today < 0;
  const offered = [...v.preset_tags, ...c.tags.filter((x) => !v.preset_tags.includes(x))];
  const groups = v.insights.groups.filter((g) => g.enough);
  const groupName = (g: MindGroup) => (g.by === "tag" ? `${t("mindByTag")} · ${tagName(g.group)}` : `${t(`mindBy_${g.by}`)} · ${t(`mindLevel_${g.by}_${g.group.split(" ")[0]}`)}`);
  return (
    <div className="mind">
      <div className={rough ? "card calm-card rough" : "card calm-card"}>
        <div>
          <h3>{t("mindCalmTitle")}</h3>
          <p className="muted small">
            {f.closed_today > 0 ? t("mindToday", { n: f.closed_today, net: money(f.net_today) }) : t("mindTodayNone")}
            {f.losing_streak_now >= 2 && ` ${t("mindStreak", { n: f.losing_streak_now })}`}
          </p>
        </div>
        {!calm && <button onClick={() => setCalm(true)}>{t("mindCalmStart")}</button>}
      </div>
      {calm && <Chat path="/p/ai.mind/ask" storageKey={CALM_KEY} calm />}

      <div className="card checkin">
        <div className="row-between">
          <h3>{t("mindCheckinTitle")}</h3>
          {v.today && <span className="chip ok">{t("mindCheckedIn")}</span>}
        </div>
        <p className="muted small">{t("mindCheckinWhy")}</p>
        <Scale label={t("mindMood")} low={t("mindBad")} high={t("mindGood")} value={c.mood} onChange={(n) => setC({ ...c, mood: n })} />
        <Scale label={t("mindSleep")} low={t("mindBad")} high={t("mindGood")} value={c.sleep} onChange={(n) => setC({ ...c, sleep: n })} />
        {v.health_today?.sleep_min != null && <p className="muted small health-hint">{t("healthSleptLast", { h: (v.health_today.sleep_min / 60).toFixed(1) })}</p>}
        <Scale label={t("mindStress")} low={t("mindLow")} high={t("mindHigh")} value={c.stress} onChange={(n) => setC({ ...c, stress: n })} />
        <div className="scale">
          <span className="scale-label">{t("mindFeel")}</span>
          <div className="mind-tags">
            {offered.map((x) => (
              <button key={x} type="button" className={c.tags.includes(x) ? "tag on" : "tag"} onClick={() => toggle(x)}>
                {tagName(x)}
              </button>
            ))}
            <input
              className="tag-input"
              value={extra}
              maxLength={24}
              placeholder={t("mindAddTag")}
              onChange={(e) => setExtra(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && extra.trim()) {
                  e.preventDefault();
                  if (!c.tags.includes(extra.trim())) setC({ ...c, tags: [...c.tags, extra.trim()] });
                  setExtra("");
                }
              }}
            />
          </div>
        </div>
        <textarea className="mind-note" rows={2} maxLength={1000} value={c.note} placeholder={t("mindNote")} onChange={(e) => setC({ ...c, note: e.target.value })} />
        <div className="inline">
          <button onClick={save} disabled={busy}>
            {v.today ? t("mindUpdate") : t("mindSave")}
          </button>
          {msg && <span className={msg.ok ? "ok small" : "error small"}>{msg.text}</span>}
        </div>
      </div>

      <div className="card">
        <h3>{t("mindInsightTitle")}</h3>
        {groups.length === 0 ? (
          <p className="muted small">{t("mindInsightEmpty", { n: v.insights.checkin_days, h: v.insights.health_days })}</p>
        ) : (
          <>
            <p className="muted small">{t("mindInsightHint", { n: v.insights.checkin_days, avg: money(v.insights.all_checkin_days.avg_net_per_day) })}</p>
            <div className="table-wrap">
              <table className="mind-table">
                <thead>
                  <tr>
                    <th>{t("mindState")}</th>
                    <th className="r">{t("mindDays")}</th>
                    <th className="r">{t("mindAvgDay")}</th>
                    <th className="r">{t("mindTradesDay")}</th>
                    <th className="r">{t("mindBreaks")}</th>
                  </tr>
                </thead>
                <tbody>
                  {groups.map((g) => (
                    <tr key={g.by + g.group}>
                      <td>{groupName(g)}</td>
                      <td className="r">{g.days}</td>
                      <td className={`r ${g.avg_net_per_day < 0 ? "neg" : "pos"}`}>{money(g.avg_net_per_day)}</td>
                      <td className="r">{g.trades_per_day}</td>
                      <td className="r">{Math.round(g.rule_break_share * 100)}%</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </>
        )}
      </div>
      <HealthCard onChange={load} />
      {!calm && <p className="muted small mind-safety">{t("mindSafety")}</p>}
    </div>
  );
}
