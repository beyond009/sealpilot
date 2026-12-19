// The state-of-mind tab (心态) of ai.mind: the calm-down card and chat, the daily check-in, how each state went,
// and the iPhone Health connection (the plugin's own /api/p/ai.mind/health, which reaches the health provider
// through the kernel with read:health and write:health; read here to prefill sleep).
import { useT } from "@sealpilot/plugin-client";
import { useEffect, useState } from "react";
import { Chat } from "../../ai-all/client/chat";
import { AiIcon, api, BusyButton, dateTime, EmptyState, ErrorState, errorText, money, Skeleton, SkeletonCards, Sparkline, Spinner } from "../../ai-all/client/kit";
import { mean, trendOf } from "./trend";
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

/** A level 1–5 drawn as a face (mood) or as filled bars (sleep, stress). */
function LevelGlyph({ kind, n }: { kind: "mood" | "sleep" | "stress"; n: number }) {
  if (kind === "mood") {
    // The mouth bends from a frown (1) to a smile (5).
    const bend = (n - 3) * 2.2;
    return (
      <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.75} strokeLinecap="round" aria-hidden="true">
        <circle cx="12" cy="12" r="9" />
        <path d="M9 9.5h.01M15 9.5h.01" strokeWidth={2.4} />
        <path d={`M8 ${15 - bend / 2} Q12 ${15 + bend} 16 ${15 - bend / 2}`} />
      </svg>
    );
  }
  return (
    <svg width="22" height="22" viewBox="0 0 24 24" aria-hidden="true">
      {[0, 1, 2, 3, 4].map((i) => (
        <rect key={i} x={2.5 + i * 4} y={18 - i * 3} width="3" height={4 + i * 3} rx="1.2" fill="currentColor" opacity={i < n ? 1 : 0.2} />
      ))}
    </svg>
  );
}

function Scale({ kind, label, value, onChange }: { kind: "mood" | "sleep" | "stress"; label: string; value: number; onChange: (v: number) => void }) {
  const t = useT();
  return (
    <div className="scale">
      <span className="scale-label" id={`scale-${kind}`}>
        {label}
      </span>
      <div className={`scale-row scale-${kind}`} role="radiogroup" aria-labelledby={`scale-${kind}`}>
        {[1, 2, 3, 4, 5].map((n) => (
          <button
            key={n}
            type="button"
            role="radio"
            aria-checked={value === n}
            className={value === n ? `on lv-${n}` : `lv-${n}`}
            onClick={() => onChange(n)}
            onKeyDown={(e) => {
              if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
                e.preventDefault();
                const next = Math.min(5, Math.max(1, value + (e.key === "ArrowRight" ? 1 : -1)));
                onChange(next);
                (e.currentTarget.parentElement?.children[next - 1] as HTMLElement | undefined)?.focus();
              }
            }}
            tabIndex={value === n ? 0 : -1}
          >
            <LevelGlyph kind={kind} n={n} />
            <span>{t(`mind_${kind}_${n}`)}</span>
          </button>
        ))}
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

type Metric = { key: string; icon: string; label: string; unit: string; value: number | null; series: (number | null)[]; fmt: (x: number) => string; lowerBetter?: boolean };

function MetricTile({ m, dayLabels }: { m: Metric; dayLabels: string[] }) {
  const t = useT();
  const avg = mean(m.series);
  return (
    <div className={m.value == null ? "metric is-empty" : "metric"}>
      <div className="metric-head">
        <AiIcon name={m.icon} size={16} />
        <span>{m.label}</span>
      </div>
      <div className="metric-value">
        {m.value == null ? (
          <span className="metric-none">{t("healthNoData")}</span>
        ) : (
          <>
            <b>{m.fmt(m.value)}</b>
            {m.unit && <span className="metric-unit">{m.unit}</span>}
          </>
        )}
      </div>
      {m.series.filter((x) => x != null).length > 1 ? (
        <div className="metric-foot">
          <Sparkline values={m.series} labels={dayLabels} width={96} height={26} label={`${m.label}, 7 days`} />
          {avg != null && <span className="muted">{t("healthAvg7", { v: m.fmt(avg) })}</span>}
        </div>
      ) : (
        <div className="metric-foot muted">{t("healthNoTrend")}</div>
      )}
    </div>
  );
}

function HealthCard({ onChange }: { onChange: () => void }) {
  const t = useT();
  const [h, setH] = useState<HealthView | null>(null);
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState("");
  const [err, setErr] = useState("");
  const load = () => {
    setErr("");
    return api<HealthView>("GET", "/p/ai.mind/health").then(setH, (e) => setErr(errorText(e)));
  };
  useEffect(() => {
    load();
  }, []);
  const connect = async () => {
    if (h?.token_set && !confirm(t("healthReplaceConfirm"))) return;
    setBusy("connect");
    setErr("");
    try {
      const r = await api<{ token: string }>("POST", "/p/ai.mind/health/token");
      setToken(r.token);
      await load();
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy("");
    }
  };
  const disconnect = async () => {
    const wipe = confirm(t("healthDeleteDataConfirm"));
    setBusy("disconnect");
    setErr("");
    try {
      await api("DELETE", `/p/ai.mind/health/token${wipe ? "?data=1" : ""}`);
      setToken("");
      await load();
      onChange();
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy("");
    }
  };
  if (!h)
    return (
      <div className="card health">
        <h3>{t("healthTitle")}</h3>
        {err ? <ErrorState text={err} onRetry={load} /> : <Skeleton lines={3} />}
      </div>
    );
  const origin = (h.app_url ?? window.location.origin).replace(/\/$/, "");
  const url = `${origin}/hook/health/${token || "sph_…"}`;
  const p = h.last_parsed as { sleep_min?: number | null; hrv_ms?: number | null; resting_hr?: number | null; steps?: number | null; dropped?: string[] } | null;
  // Oldest first, for the sparklines.
  const week = h.days.slice(0, 7).reverse();
  const dayLabels = week.map((d) => d.date ?? "");
  const metrics: Metric[] = [
    { key: "sleep", icon: "moon", label: t("healthSleep"), unit: "h", value: p?.sleep_min == null ? null : p.sleep_min / 60, series: week.map((d) => (d.sleep_min == null ? null : Math.round((d.sleep_min / 60) * 10) / 10)), fmt: (x) => x.toFixed(1) },
    { key: "hrv", icon: "hrv", label: "HRV", unit: "ms", value: p?.hrv_ms ?? null, series: week.map((d) => d.hrv_ms), fmt: (x) => x.toFixed(0) },
    { key: "rhr", icon: "heart", label: t("healthRhr"), unit: "bpm", value: p?.resting_hr ?? null, series: week.map((d) => d.resting_hr), fmt: (x) => x.toFixed(0), lowerBetter: true },
    { key: "steps", icon: "steps", label: t("healthSteps"), unit: "", value: p?.steps ?? null, series: week.map((d) => d.steps), fmt: (x) => Math.round(x).toLocaleString() },
  ];
  return (
    <div className="card health">
      <div className="health-head">
        <div>
          <h3>{t("healthTitle")}</h3>
          <p className="muted small">{t("healthWhy")}</p>
        </div>
        <span className={h.token_set ? (h.last_at ? "chip ok" : "chip warn") : "chip"}>
          <span className="chip-dot" aria-hidden="true" />
          {h.token_set ? (h.last_at ? t("healthLast", { time: dateTime(h.last_at) }) : t("healthWaiting")) : t("healthOff")}
        </span>
      </div>
      {!h.token_set && !token && (
        <EmptyState
          icon="heart"
          title={t("healthOffTitle")}
          text={t("healthOffText")}
          action={
            <BusyButton busy={busy === "connect"} onClick={connect}>
              {t("healthConnect")}
            </BusyButton>
          }
        />
      )}
      {token && (
        <div className="health-setup">
          <p className="small">{t("healthUrlOnce")}</p>
          <CopyField value={url} />
          <ol className="small">
            {[1, 2, 3, 4, 5, 6, 7].map((i) => (
              <li key={i}>{t(`healthStep${i}`)}</li>
            ))}
          </ol>
          <p className="muted small">{t("healthPrivacy")}</p>
        </div>
      )}
      {h.token_set && !p && !token && <EmptyState icon="hrv" title={t("healthWaiting")} text={t("healthWaitText")} />}
      {h.token_set && p && (
        <>
          <div className="health-metrics">
            {metrics.map((m) => (
              <MetricTile key={m.key} m={m} dayLabels={dayLabels} />
            ))}
          </div>
          {p.dropped && p.dropped.length > 0 && <p className="warn small">{t("healthDropped", { list: p.dropped.join("; ") })}</p>}
          <div className="health-more">
            {h.days.length > 1 && (
              <details>
                <summary>
                  <AiIcon name="chevron" size={14} />
                  {t("healthDays7")}
                </summary>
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
              </details>
            )}
            {h.last_raw && (
              <details>
                <summary>
                  <AiIcon name="chevron" size={14} />
                  {t("healthRaw")}
                </summary>
                <pre className="md-code small">{h.last_raw}</pre>
              </details>
            )}
          </div>
        </>
      )}
      {h.token_set && (
        <div className="inline health-actions">
          {!token && (
            <button className="link" onClick={connect} disabled={!!busy}>
              {busy === "connect" && <Spinner />}
              {t("healthNewUrl")}
            </button>
          )}
          <button className="link danger" onClick={disconnect} disabled={!!busy}>
            {busy === "disconnect" && <Spinner />}
            {t("healthDisconnect")}
          </button>
        </div>
      )}
      {err && <ErrorState compact text={err} />}
    </div>
  );
}

/** The check-ins of the last two weeks as three small lines. */
function TrendCard({ recent }: { recent: Checkin[] }) {
  const t = useT();
  const today = Math.floor(Date.now() / 86_400_000);
  const tr = trendOf(recent, today, 14);
  const labels = tr.days.map((d) => new Date(d * 86_400_000).toISOString().slice(5, 10));
  const rows: { k: "mood" | "sleep" | "stress"; label: string }[] = [
    { k: "mood", label: t("mindMood") },
    { k: "sleep", label: t("mindSleep") },
    { k: "stress", label: t("mindStress") },
  ];
  return (
    <div className="card mind-trend">
      <div className="row-between">
        <h3>{t("mindTrendTitle")}</h3>
        <span className="muted small">{t("mindTrendDays", { n: tr.count })}</span>
      </div>
      {tr.count < 2 ? (
        <EmptyState icon="weekly" text={t("mindTrendEmpty")} />
      ) : (
        <div className="trend-rows">
          {rows.map(({ k, label }) => {
            const avg = mean(tr[k]);
            const last = [...tr[k]].reverse().find((x) => x != null) ?? null;
            return (
              <div key={k} className={`trend-row trend-${k}`}>
                <span className="trend-label">{label}</span>
                <Sparkline values={tr[k]} labels={labels} min={1} max={5} width={200} height={34} className="trend-spark" bridge dots label={`${label}, 14 days`} />
                <span className="trend-now">
                  {last != null && (
                    <>
                      <LevelGlyph kind={k} n={last} />
                      <span>{t(`mind_${k}_${last}`)}</span>
                    </>
                  )}
                </span>
                <span className="trend-avg muted">{avg != null && t("mindAvgOf", { v: avg.toFixed(1) })}</span>
              </div>
            );
          })}
          <div className="trend-axis muted" aria-hidden="true">
            <span>{labels[0]}</span>
            <span>{t("mindTodayShort")}</span>
          </div>
        </div>
      )}
    </div>
  );
}

/** How days in each state went: a bar either side of zero for the average result per day. */
function Insights({ v, tagName }: { v: MindView; tagName: (x: string) => string }) {
  const t = useT();
  const groups = v.insights.groups.filter((g) => g.enough);
  const most = Math.max(1, ...groups.map((g) => Math.abs(g.avg_net_per_day)));
  const stateName = (g: MindGroup) => (g.by === "tag" ? tagName(g.group) : t(`mindLevel_${g.by}_${g.group.split(" ")[0]}`));
  const byName = (g: MindGroup) => (g.by === "tag" ? t("mindByTag") : t(`mindBy_${g.by}`));
  return (
    <div className="card mind-insights">
      <h3>{t("mindInsightTitle")}</h3>
      {groups.length === 0 ? (
        <EmptyState icon="mind" text={t("mindInsightEmpty", { n: v.insights.checkin_days, h: v.insights.health_days })} />
      ) : (
        <>
          <p className="muted small">{t("mindInsightHint", { n: v.insights.checkin_days, avg: money(v.insights.all_checkin_days.avg_net_per_day) })}</p>
          <ul className="insight-list">
            {groups.map((g) => {
              const w = (Math.abs(g.avg_net_per_day) / most) * 50;
              return (
                <li key={g.by + g.group}>
                  <div className="insight-name">
                    <span className="insight-by">{byName(g)}</span>
                    <strong>{stateName(g)}</strong>
                  </div>
                  <div className="insight-bar" aria-hidden="true">
                    <span className={g.avg_net_per_day < 0 ? "neg-bar" : "pos-bar"} style={g.avg_net_per_day < 0 ? { right: "50%", width: `${w}%` } : { left: "50%", width: `${w}%` }} />
                  </div>
                  <b className={`insight-net ${g.avg_net_per_day < 0 ? "neg" : "pos"}`}>{money(g.avg_net_per_day)}</b>
                  <span className="insight-meta muted">{t("mindInsightMeta", { d: g.days, n: g.trades_per_day, b: Math.round(g.rule_break_share * 100) })}</span>
                </li>
              );
            })}
          </ul>
        </>
      )}
    </div>
  );
}

export function Mind() {
  const t = useT();
  const [v, setV] = useState<MindView | null>(null);
  const [c, setC] = useState<Checkin>({ mood: 3, sleep: 3, stress: 3, tags: [], note: "" });
  const [extra, setExtra] = useState("");
  const [busy, setBusy] = useState(false);
  const [loadErr, setLoadErr] = useState("");
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [justSaved, setJustSaved] = useState(false);
  const [calm, setCalm] = useState(() => {
    // The calm banner on the Live page opens the chat.
    const asked = sessionStorage.getItem(CALM_OPEN) === "1";
    sessionStorage.removeItem(CALM_OPEN);
    return asked || (!!localStorage.getItem(CALM_KEY) && localStorage.getItem(CALM_KEY) !== "[]");
  });
  const load = () => {
    setLoadErr("");
    return api<MindView>("GET", "/p/ai.mind/mind").then(
      (r) => {
        setV(r);
        if (r.today) setC(r.today);
        else if (r.health_today?.sleep_min != null) setC((c) => ({ ...c, sleep: sleepScore(r.health_today!.sleep_min!) }));
      },
      (e) => setLoadErr(errorText(e)),
    );
  };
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
      setJustSaved(true);
      setTimeout(() => setJustSaved(false), 2400);
      setMsg({ ok: true, text: t("mindSaved") });
      await load();
    } catch (e) {
      setMsg({ ok: false, text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  if (!v)
    return loadErr ? (
      <ErrorState text={loadErr} onRetry={load} />
    ) : (
      <div className="mind">
        <SkeletonCards n={1} />
        <div className="mind-grid">
          <SkeletonCards n={1} />
          <SkeletonCards n={1} />
        </div>
      </div>
    );
  const f = v.today_facts;
  const rough = f.losing_streak_now >= 3 || f.net_today < 0;
  const offered = [...v.preset_tags, ...c.tags.filter((x) => !v.preset_tags.includes(x))];
  return (
    <div className="mind">
      <div className={rough ? "card calm-card rough" : "card calm-card"}>
        <span className="calm-icon" aria-hidden="true">
          <AiIcon name="mind" size={20} />
        </span>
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

      <div className="mind-grid">
        <div className="card checkin">
          <div className="row-between">
            <h3>{t("mindCheckinTitle")}</h3>
            {v.today && (
              <span className="chip ok">
                <AiIcon name="check" size={12} />
                {t("mindCheckedIn")}
              </span>
            )}
          </div>
          <p className="muted small">{t("mindCheckinWhy")}</p>
          <Scale kind="mood" label={t("mindMood")} value={c.mood} onChange={(n) => setC({ ...c, mood: n })} />
          <Scale kind="sleep" label={t("mindSleep")} value={c.sleep} onChange={(n) => setC({ ...c, sleep: n })} />
          {v.health_today?.sleep_min != null && (
            <p className="muted small health-hint">
              <AiIcon name="moon" size={13} />
              {t("healthSleptLast", { h: (v.health_today.sleep_min / 60).toFixed(1) })}
            </p>
          )}
          <Scale kind="stress" label={t("mindStress")} value={c.stress} onChange={(n) => setC({ ...c, stress: n })} />
          <div className="scale">
            <span className="scale-label">{t("mindFeel")}</span>
            <div className="mind-tags">
              {offered.map((x) => (
                <button key={x} type="button" aria-pressed={c.tags.includes(x)} className={c.tags.includes(x) ? "tag on" : "tag"} onClick={() => toggle(x)}>
                  {c.tags.includes(x) && <AiIcon name="check" size={12} />}
                  {tagName(x)}
                </button>
              ))}
              <input
                className="tag-input"
                value={extra}
                maxLength={24}
                placeholder={t("mindAddTag")}
                aria-label={t("mindAddTag")}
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
          <textarea className="mind-note" rows={2} maxLength={1000} value={c.note} placeholder={t("mindNote")} aria-label={t("mindNote")} onChange={(e) => setC({ ...c, note: e.target.value })} />
          <div className="checkin-actions">
            <button onClick={save} disabled={busy} className={justSaved ? "checkin-save is-done" : "checkin-save"} aria-busy={busy || undefined}>
              {busy ? <Spinner /> : justSaved ? <span className="done-check" aria-hidden="true"><AiIcon name="check" size={16} /></span> : null}
              <span>{justSaved ? t("mindSavedShort") : v.today ? t("mindUpdate") : t("mindSave")}</span>
            </button>
            {msg && !msg.ok && <ErrorState compact text={msg.text} onRetry={save} />}
            {msg?.ok && !justSaved && <span className="muted small">{t("mindSavedAt")}</span>}
          </div>
        </div>
        <TrendCard recent={v.recent} />
      </div>

      <Insights v={v} tagName={tagName} />
      <HealthCard onChange={load} />
      {!calm && <p className="muted small mind-safety">{t("mindSafety")}</p>}
    </div>
  );
}
