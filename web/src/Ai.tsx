import { Slot, usePluginHost, useSlotList } from "@sealpilot/plugin-client/host";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { api, ApiError, errorText, type AiAnswer, type AiFeatures, type AiNote, type AiProtocol, type AiSettings, type AiView, type ChatTurn, type FillView } from "./api";
import { dateTime, money, price } from "./format";
import { useLang, useT } from "./i18n";
import { Markdown } from "./md";

type Preset = { id: string; name: string; protocol: AiProtocol; base_url: string; model: string; keyUrl?: string };

/** Starting points only: every field stays editable, and "List models" asks the service for its current names. */
export const PRESETS: Preset[] = [
  { id: "deepseek", name: "DeepSeek", protocol: "openai", base_url: "https://api.deepseek.com", model: "deepseek-chat", keyUrl: "https://platform.deepseek.com/api_keys" },
  { id: "qwen", name: "通义千问 Qwen (DashScope)", protocol: "openai", base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1", model: "qwen-plus", keyUrl: "https://bailian.console.aliyun.com/" },
  { id: "kimi", name: "Kimi (Moonshot)", protocol: "openai", base_url: "https://api.moonshot.cn/v1", model: "kimi-k2-turbo-preview", keyUrl: "https://platform.moonshot.cn/console/api-keys" },
  { id: "glm", name: "智谱 GLM", protocol: "openai", base_url: "https://open.bigmodel.cn/api/paas/v4", model: "glm-4.6", keyUrl: "https://open.bigmodel.cn/usercenter/apikeys" },
  { id: "doubao", name: "豆包 Doubao (火山方舟)", protocol: "openai", base_url: "https://ark.cn-beijing.volces.com/api/v3", model: "", keyUrl: "https://console.volcengine.com/ark" },
  { id: "siliconflow", name: "SiliconFlow 硅基流动", protocol: "openai", base_url: "https://api.siliconflow.cn/v1", model: "deepseek-ai/DeepSeek-V3", keyUrl: "https://cloud.siliconflow.cn/account/ak" },
  { id: "openai", name: "OpenAI", protocol: "openai", base_url: "https://api.openai.com/v1", model: "", keyUrl: "https://platform.openai.com/api-keys" },
  { id: "claude", name: "Claude (Anthropic)", protocol: "anthropic", base_url: "https://api.anthropic.com", model: "claude-opus-5-5", keyUrl: "https://platform.claude.com/settings/keys" },
  { id: "grok", name: "Grok (xAI)", protocol: "openai", base_url: "https://api.x.ai/v1", model: "", keyUrl: "https://console.x.ai/" },
  { id: "gemini", name: "Google Gemini", protocol: "gemini", base_url: "https://generativelanguage.googleapis.com/v1beta", model: "", keyUrl: "https://aistudio.google.com/apikey" },
  { id: "openrouter", name: "OpenRouter", protocol: "openai", base_url: "https://openrouter.ai/api/v1", model: "", keyUrl: "https://openrouter.ai/keys" },
  { id: "custom", name: "", protocol: "openai", base_url: "", model: "" },
];

const FEATURES: (keyof AiFeatures)[] = ["ask", "mind", "precedent", "rule_coach", "trade_review", "daily_note", "weekly_review", "alert_advice"];

export function useAiView() {
  const [view, setView] = useState<AiView | null>(null);
  useEffect(() => {
    api<AiView>("GET", "/ai/settings").then(setView, () => {});
  }, []);
  return [view, setView] as const;
}

export function AiPage() {
  const t = useT();
  const [view, setView] = useAiView();
  const [tab, setTab] = useState<"ask" | "rules" | "precedent" | "mind" | "settings" | `plug:${string}` | null>(null);
  const host = usePluginHost();
  const plugTabs = useSlotList("ai.tab");
  useEffect(() => {
    if (!view || tab !== null) return;
    // Another page can ask for a tab (the rules page opens the coach).
    const want = sessionStorage.getItem("sealpilot.aiTab");
    sessionStorage.removeItem("sealpilot.aiTab");
    if (want === "rules") setTab("rules");
    else setTab(view.settings.enabled && view.settings.features.ask ? "ask" : "settings");
  }, [view, tab]);
  if (!view || !tab) return null;
  return (
    <section className="ai-page">
      <div className="row-between ai-head">
        <div>
          <h2>{t("aiTitle")}</h2>
          <p className="muted">{t("aiIntro")}</p>
        </div>
        <div className="seg">
          <button className={tab === "ask" ? "on" : ""} onClick={() => setTab("ask")}>
            {t("aiTabAsk")}
          </button>
          <button className={tab === "rules" ? "on" : ""} onClick={() => setTab("rules")}>
            {t("aiTabRules")}
          </button>
          <button className={tab === "precedent" ? "on" : ""} onClick={() => setTab("precedent")}>
            {t("aiTabPrecedent")}
          </button>
          <button className={tab === "mind" ? "on" : ""} onClick={() => setTab("mind")}>
            {t("aiTabMind")}
          </button>
          {plugTabs.map((c) => (
            <button key={c.id} className={tab === `plug:${c.id}` ? "on" : ""} onClick={() => setTab(`plug:${c.id}`)}>
              {host.displayName(c.pluginId)}
            </button>
          ))}
          <button className={tab === "settings" ? "on" : ""} onClick={() => setTab("settings")}>
            {t("aiTabSettings")}
          </button>
        </div>
      </div>
      {tab.startsWith("plug:") ? (
        <Slot name="ai.tab" filter={(c) => `plug:${c.id}` === tab} />
      ) : tab === "mind" ? (
        view.settings.enabled && view.settings.features.mind ? (
          <Mind />
        ) : (
          <div className="card precedent-off">
            <h3>{t("mindIntro")}</h3>
            <p className="muted">{t("mindOff")}</p>
            <button className="secondary" onClick={() => setTab("settings")}>
              {t("aiOpenSettings")}
            </button>
          </div>
        )
      ) : tab === "precedent" ? (
        view.settings.enabled && view.settings.features.precedent ? (
          <Precedents />
        ) : (
          <div className="card precedent-off">
            <h3>{t("aiPrecIntro")}</h3>
            <p className="muted">{t("aiPrecOff")}</p>
            <button className="secondary" onClick={() => setTab("settings")}>
              {t("aiOpenSettings")}
            </button>
          </div>
        )
      ) : tab === "rules" ? (
        view.settings.enabled && view.settings.features.rule_coach ? (
          <RuleCoach />
        ) : (
          <div className="card">
            <p className="muted">{t("aiCoachOff")}</p>
            <button className="secondary" onClick={() => setTab("settings")}>
              {t("aiOpenSettings")}
            </button>
          </div>
        )
      ) : tab === "ask" ? (
        view.settings.enabled && view.settings.features.ask ? (
          <Chat />
        ) : (
          <div className="card">
            <p className="muted">{t("aiAskOff")}</p>
            <button className="secondary" onClick={() => setTab("settings")}>
              {t("aiOpenSettings")}
            </button>
          </div>
        )
      ) : (
        <>
          <Settings view={view} onSaved={setView} />
          <McpCard />
        </>
      )}
    </section>
  );
}

// ---------- chat ----------

const CHAT_KEY = "sealpilot.chat";
const CALM_KEY = "sealpilot.calm";

type Lookup = { name: string; args: Record<string, unknown> };

/** Ask with live progress: each lookup is reported as it starts. Falls back to the plain endpoint where there is no stream. */
async function askStream(body: unknown, signal: AbortSignal, onLookup: (l: Lookup) => void): Promise<AiAnswer> {
  const res = await fetch("/api/ai/ask/stream", {
    method: "POST",
    credentials: "same-origin",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
    signal,
  });
  if (res.status === 404 || res.status === 405) return api<AiAnswer>("POST", "/ai/ask", body);
  if (!res.ok) {
    const d = await res.json().catch(() => ({}));
    throw new ApiError(res.status, d.error ?? `HTTP ${res.status}`, d.details);
  }
  if (!(res.headers.get("content-type") ?? "").includes("ndjson") || !res.body) return res.json();
  const reader = res.body.pipeThrough(new TextDecoderStream()).getReader();
  let buf = "";
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    buf += value;
    let nl;
    while ((nl = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, nl).trim();
      buf = buf.slice(nl + 1);
      if (!line) continue;
      const ev = JSON.parse(line);
      if (ev.type === "tool") onLookup({ name: ev.name, args: ev.args ?? {} });
      else if (ev.type === "answer") return ev.answer as AiAnswer;
      else if (ev.type === "error") throw new ApiError(502, ev.error);
    }
  }
  throw new ApiError(502, "the answer was cut off: try again");
}

function useLookupText() {
  const t = useT();
  return (l: Lookup) => {
    const base = t(`aiTool_${l.name}`);
    const g = typeof l.args.group_by === "string" ? l.args.group_by : "";
    return g ? `${base} · ${t("aiBy", { g: t(`aiGroup_${g}`) })}` : base;
  };
}

function Chat({ mode }: { mode?: "calm" }) {
  const t = useT();
  const lang = useLang();
  const key = mode === "calm" ? CALM_KEY : CHAT_KEY;
  const [turns, setTurns] = useState<(ChatTurn & { meta?: AiAnswer })[]>(() => {
    try {
      return JSON.parse(localStorage.getItem(key) ?? sessionStorage.getItem(key) ?? "[]");
    } catch {
      return [];
    }
  });
  const [input, setInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const [lookups, setLookups] = useState<Lookup[]>([]);
  const abort = useRef<AbortController | null>(null);
  const lookupText = useLookupText();
  const end = useRef<HTMLDivElement>(null);
  useEffect(() => {
    // Kept until "new chat", across reloads and closed tabs (this browser only).
    localStorage.setItem(key, JSON.stringify(turns.slice(-40)));
    end.current?.scrollIntoView({ block: "nearest" });
  }, [turns, busy, lookups]);
  useEffect(() => () => abort.current?.abort(), []);
  const send = async (q: string) => {
    q = q.trim();
    if (!q || busy) return;
    const next = [...turns, { role: "user" as const, content: q }];
    setTurns(next);
    setInput("");
    setErr("");
    setBusy(true);
    setLookups([]);
    const ctl = new AbortController();
    abort.current = ctl;
    try {
      const a = await askStream({ messages: next.map(({ role, content }) => ({ role, content })), lang, mode: mode ?? "" }, ctl.signal, (l) =>
        setLookups((x) => [...x, l]),
      );
      setTurns([...next, { role: "assistant", content: a.text || t("aiEmpty"), meta: a }]);
    } catch (e) {
      if (!ctl.signal.aborted) setErr(errorText(e));
      // Keep the question in the box so it can be sent again.
      setTurns(turns);
      setInput(q);
    } finally {
      abort.current = null;
      setBusy(false);
    }
  };
  const examples = mode === "calm" ? [t("mindEx1"), t("mindEx2"), t("mindEx3"), t("mindEx4")] : [t("aiEx1"), t("aiEx2"), t("aiEx3"), t("aiEx4"), t("aiEx5")];
  return (
    <div className={mode === "calm" ? "card chat calm" : "card chat"}>
      {turns.length === 0 ? (
        <div className="chat-empty">
          <p className="muted">{mode === "calm" ? t("mindCalmHint") : t("aiAskHint")}</p>
          <div className="chips">
            {examples.map((e) => (
              <button key={e} className="secondary" onClick={() => send(e)}>
                {e}
              </button>
            ))}
          </div>
        </div>
      ) : (
        <div className="chat-log">
          {turns.map((m, i) => (
            <div key={i} className={`msg ${m.role}`}>
              {m.role === "user" ? <p>{m.content}</p> : <Markdown text={m.content} />}
              {m.role === "assistant" && (
                <div className="msg-meta muted small">
                  <span>
                    {m.meta && m.meta.tools_used.length > 0 && t("aiLookedUp", { n: m.meta.tools_used.length })}
                    {m.meta?.truncated && ` · ${t("aiTruncated")}`}
                  </span>
                  <CopyButton text={m.content} />
                </div>
              )}
            </div>
          ))}
          {busy && (
            <div className="msg assistant muted">
              <p>{t("aiThinking")}</p>
              {lookups.length > 0 && (
                <ul className="lookups small">
                  {lookups.map((l, i) => (
                    <li key={i}>{lookupText(l)}</li>
                  ))}
                </ul>
              )}
              <button type="button" className="link" onClick={() => abort.current?.abort()}>
                {t("aiStop")}
              </button>
            </div>
          )}
          <div ref={end} />
        </div>
      )}
      {err && <p className="error">{err}</p>}
      <form
        className="chat-input"
        onSubmit={(e) => {
          e.preventDefault();
          send(input);
        }}
      >
        <textarea
          value={input}
          rows={2}
          placeholder={mode === "calm" ? t("mindPlaceholder") : t("aiPlaceholder")}
          onChange={(e) => setInput(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
              e.preventDefault();
              send(input);
            }
          }}
        />
        <div className="chat-actions">
          <button disabled={busy || !input.trim()}>{t("aiSend")}</button>
          {turns.length > 0 && (
            <button type="button" className="link" disabled={busy} onClick={() => setTurns([])}>
              {t("aiNewChat")}
            </button>
          )}
        </div>
      </form>
      <p className="muted small">{mode === "calm" ? t("mindSafety") : t("aiDisclaimer")}</p>
    </div>
  );
}

function CopyButton({ text }: { text: string }) {
  const t = useT();
  const [done, setDone] = useState(false);
  return (
    <button
      type="button"
      className="link small"
      onClick={() =>
        navigator.clipboard?.writeText(text).then(() => {
          setDone(true);
          setTimeout(() => setDone(false), 1500);
        })
      }
    >
      {done ? t("aiCopied") : t("aiCopy")}
    </button>
  );
}

// ---------- state of mind ----------

type Checkin = { day?: number; ts?: number; mood: number; sleep: number; stress: number; tags: string[]; note: string };
type MindGroup = { by: "sleep" | "stress" | "mood" | "tag" | "sleep_hours" | "hrv" | "resting_hr"; group: string; days: number; avg_net_per_day: number; trades_per_day: number; rule_break_share: number; enough: boolean };
type HealthDay = { day: number; date?: string; ts: number; sleep_min: number | null; hrv_ms: number | null; resting_hr: number | null; steps: number | null };
type HealthView = { token_set: boolean; last_at: number | null; last_raw: string | null; last_parsed: Record<string, unknown> | null; days: HealthDay[]; app_url: string | null };
type MindView = {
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
  const load = () => api<HealthView>("GET", "/health").then(setH, (e) => setErr(errorText(e)));
  useEffect(() => {
    load();
  }, []);
  const connect = async () => {
    if (h?.token_set && !confirm(t("healthReplaceConfirm"))) return;
    setBusy(true);
    try {
      const r = await api<{ token: string }>("POST", "/health/token");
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
      await api("DELETE", `/health/token${wipe ? "?data=1" : ""}`);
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

function Mind() {
  const t = useT();
  const [v, setV] = useState<MindView | null>(null);
  const [c, setC] = useState<Checkin>({ mood: 3, sleep: 3, stress: 3, tags: [], note: "" });
  const [extra, setExtra] = useState("");
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [calm, setCalm] = useState(() => !!localStorage.getItem(CALM_KEY) && localStorage.getItem(CALM_KEY) !== "[]");
  const load = () =>
    api<MindView>("GET", "/mind").then(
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
      await api("PUT", "/mind/checkin", c);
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
      {calm && <Chat mode="calm" />}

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

// ---------- precedent ----------

type PrecCondition = { kind: "after_win"; minutes: number } | { kind: "day_down"; usd: number } | { kind: "same_dir_open"; count: number } | { kind: "large"; times: number };
type PrecResult = {
  base: string;
  dir: "long" | "short";
  opened_ms: number;
  similar: number;
  wins: number;
  win_rate: number;
  net: number;
  base_win_rate: number;
  conditions: PrecCondition[];
  examples: { base: string; dir: string; closed_ms: number; net: number }[];
  quote: string | null;
  top_tag: [string, number] | null;
  bad: boolean;
};
type PrecItem = { id?: number; ts?: number; sent?: boolean; result: PrecResult; text?: string | null };

function condText(c: PrecCondition, t: ReturnType<typeof useT>) {
  switch (c.kind) {
    case "after_win":
      return t("aiPrecAfterWin", { n: c.minutes });
    case "day_down":
      return t("aiPrecDayDown", { n: c.usd });
    case "same_dir_open":
      return t("aiPrecCrowd", { n: c.count });
    case "large":
      return t("aiPrecLarge", { n: c.times });
  }
}

function PrecCard({ item, preview }: { item: PrecItem; preview?: boolean }) {
  const t = useT();
  const r = item.result;
  const enough = r.similar >= 8;
  const verdict = !enough ? "thin" : r.bad ? "bad" : "ok";
  return (
    <article className={`prec-card prec-${verdict}`}>
      <header>
        <strong>
          {r.base} {r.dir === "long" ? t("long") : t("short")}
        </strong>
        <span className="muted small">{t("aiPrecOpened", { time: dateTime(r.opened_ms) })}</span>
        <span className={`chip ${verdict === "bad" ? "warn" : verdict === "ok" ? "ok" : ""}`}>
          {verdict === "bad" ? (preview ? t("aiPrecWouldSend") : item.sent ? t("aiPrecSent") : t("aiPrecBad")) : verdict === "ok" ? t("aiPrecFine") : t("aiPrecThin")}
        </span>
      </header>
      {r.conditions.length > 0 && (
        <div className="prec-conds">
          {r.conditions.map((c, i) => (
            <span key={i} className="prec-cond">
              {condText(c, t)}
            </span>
          ))}
        </div>
      )}
      {enough ? (
        <div className="prec-stats">
          <div>
            <span className="muted small">{t("aiPrecSimilar")}</span>
            <b>{r.similar}</b>
          </div>
          <div>
            <span className="muted small">{t("aiPrecWinRate")}</span>
            <b className={r.win_rate + 0.05 < r.base_win_rate ? "neg" : undefined}>{Math.round(r.win_rate * 100)}%</b>
            <span className="muted small">{t("aiPrecUsual", { n: Math.round(r.base_win_rate * 100) })}</span>
          </div>
          <div>
            <span className="muted small">{t("aiPrecNet")}</span>
            <b className={r.net < 0 ? "neg" : "pos"}>{money(r.net)}</b>
          </div>
        </div>
      ) : (
        <p className="muted small">{t("aiPrecThinText", { n: r.similar })}</p>
      )}
      {r.top_tag && <p className="small">{t("aiPrecTag", { n: r.top_tag[1], tag: r.top_tag[0] })}</p>}
      {r.quote && <blockquote className="prec-quote">{r.quote}</blockquote>}
      {item.text && item.text.includes("💡") && <p className="small prec-tip">💡 {item.text.split("💡").pop()?.trim()}</p>}
    </article>
  );
}

function Precedents() {
  const t = useT();
  const [items, setItems] = useState<PrecItem[] | null>(null);
  const [preview, setPreview] = useState<PrecItem[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  useEffect(() => {
    api<{ items: PrecItem[] }>("GET", "/ai/precedents").then((r) => setItems(r.items), (e) => setErr(errorText(e)));
  }, []);
  const tryNow = async () => {
    setBusy(true);
    setErr("");
    try {
      const r = await api<{ items: PrecItem[] }>("POST", "/ai/precedents/preview");
      setPreview(r.items);
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="precedents">
      <div className="card prec-intro">
        <h3>{t("aiPrecIntro")}</h3>
        <p className="muted small">{t("aiPrecHow")}</p>
        <div className="inline">
          <button className="secondary" onClick={tryNow} disabled={busy}>
            {busy ? t("checking") : t("aiPrecTry")}
          </button>
        </div>
        {err && <p className="error">{err}</p>}
        {preview && (preview.length === 0 ? <p className="muted small">{t("aiPrecNoOpen")}</p> : <div className="prec-list">{preview.map((it, i) => <PrecCard key={i} item={it} preview />)}</div>)}
      </div>
      <h4 className="prec-head">{t("aiPrecRecent")}</h4>
      {items === null ? null : items.length === 0 ? (
        <p className="muted small">{t("aiPrecNone")}</p>
      ) : (
        <div className="prec-list">
          {items.map((it) => (
            <PrecCard key={it.id} item={it} />
          ))}
        </div>
      )}
    </div>
  );
}

// ---------- rule coach ----------

type CoachChange = { field: string; from: unknown; to: unknown; reason: string };
type Proposal = { summary: string; changes: CoachChange[]; rejected: { field: string; why: string }[]; trades: number; model: string; created_at: number };
// The trial scorecard is recomputed when these change.
const TRIAL_FIELDS = ["max_loss_usd", "max_hold_hours", "daily_loss_limit_usd", "cooldown_after_win_min"];

function useFieldLabel() {
  const t = useT();
  return (f: string) => (f.startsWith("enabled.") ? t(`r_${f.slice(8)}`) : f === "watchlist" ? t("aiCoachWatchlist") : t(`f_${f}`));
}

function showValue(v: unknown, t: ReturnType<typeof useT>): string {
  if (typeof v === "boolean") return v ? t("aiCoachOn") : t("aiCoachOff2");
  if (Array.isArray(v)) return v.length ? v.join(", ") : "—";
  return String(v);
}

function RuleCoach() {
  const t = useT();
  const lang = useLang();
  const label = useFieldLabel();
  const [p, setP] = useState<Proposal | null>(null);
  const [pick, setPick] = useState<Record<string, boolean>>({});
  const [busy, setBusy] = useState("");
  const [err, setErr] = useState("");
  const [done, setDone] = useState("");
  const [say, setSay] = useState("");
  const [trial, setTrial] = useState(false);
  useEffect(() => {
    api<{ active: unknown }>("GET", "/trial").then((r) => setTrial(!!r.active), () => {});
  }, []);
  const run = async (instruction = "") => {
    setBusy("suggest");
    setErr("");
    setDone("");
    try {
      const r = await api<Proposal>("POST", "/ai/rules/suggest", { lang, instruction, previous: instruction && p ? { summary: p.summary, changes: p.changes } : undefined });
      setP(r);
      setPick(Object.fromEntries(r.changes.map((c) => [c.field, true])));
      setSay("");
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy("");
    }
  };
  const chosen = p?.changes.filter((c) => pick[c.field]) ?? [];
  const apply = async () => {
    setBusy("apply");
    setErr("");
    try {
      // Start from the rules as saved now, so nothing else on the rules page changes.
      const cur = await api<Record<string, unknown>>("GET", "/settings/rules");
      const next: Record<string, unknown> = { ...cur, enabled: { ...(cur.enabled as object) } };
      for (const c of chosen) {
        if (c.field.startsWith("enabled.")) (next.enabled as Record<string, unknown>)[c.field.slice(8)] = c.to;
        else next[c.field] = c.to;
      }
      await api("PUT", "/settings/rules", next);
      setDone(t("aiCoachApplied", { n: chosen.length }));
      setP(null);
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy("");
    }
  };
  const touchesTrial = trial && chosen.some((c) => TRIAL_FIELDS.includes(c.field));
  return (
    <div className="card coach">
      {!p && (
        <div className="coach-start">
          <h3>{t("aiCoachIntro")}</h3>
          <ol className="coach-steps">
            {[t("aiCoachHow1"), t("aiCoachHow2"), t("aiCoachHow3")].map((x, i) => (
              <li key={i}>
                <span className="step-no">{i + 1}</span>
                <span className="muted small">{x}</span>
              </li>
            ))}
          </ol>
          <div className="inline">
            <button onClick={() => run()} disabled={!!busy}>
              {busy === "suggest" ? t("aiCoachWorking") : t("aiCoachStart")}
            </button>
          </div>
        </div>
      )}
      {p && (
        <>
          {p.summary && <p className="coach-summary">{p.summary}</p>}
          {p.changes.length === 0 ? (
            <p className="muted">{t("aiCoachNoChange")}</p>
          ) : (
            <ul className="coach-list">
              {p.changes.map((c) => (
                <li key={c.field}>
                  <label className="check">
                    <input type="checkbox" checked={!!pick[c.field]} onChange={(e) => setPick({ ...pick, [c.field]: e.target.checked })} />
                    <span>
                      <strong>{label(c.field)}</strong>
                      <span className="coach-delta">
                        <span className="from">{showValue(c.from, t)}</span>
                        <span aria-hidden="true">→</span>
                        <b>{showValue(c.to, t)}</b>
                      </span>
                      <span className="muted small block">{c.reason}</span>
                    </span>
                  </label>
                </li>
              ))}
            </ul>
          )}
          {touchesTrial && <p className="warn small">{t("aiCoachTrial")}</p>}
          <p className="muted small">{t("aiCoachBasis", { n: p.trades, m: p.model })}</p>
          <div className="inline">
            <button onClick={apply} disabled={!!busy || chosen.length === 0}>
              {busy === "apply" ? t("checking") : t("aiCoachApply", { n: chosen.length })}
            </button>
            <button type="button" className="link" onClick={() => setP(null)} disabled={!!busy}>
              {t("aiCoachDiscard")}
            </button>
          </div>
          <form
            className="coach-refine"
            onSubmit={(e) => {
              e.preventDefault();
              if (say.trim()) run(say.trim());
            }}
          >
            <input value={say} onChange={(e) => setSay(e.target.value)} placeholder={t("aiCoachRefine")} maxLength={1000} />
            <button className="secondary" disabled={!!busy || !say.trim()}>
              {busy === "suggest" ? t("aiCoachWorking") : t("aiCoachRevise")}
            </button>
          </form>
        </>
      )}
      {done && (
        <p className="ok">
          {done}{" "}
          <a href="#rules">{t("aiCoachSeeRules")}</a>
        </p>
      )}
      {err && <p className="error">{err}</p>}
      <p className="muted small">{t("aiCoachNote")}</p>
    </div>
  );
}

// ---------- settings ----------

/** The model connection is saved together, after a successful test; features save as soon as they are switched. */
function Settings({ view, onSaved }: { view: AiView; onSaved: (v: AiView) => void }) {
  return (
    <div className="ai-settings">
      <Connection view={view} onSaved={onSaved} />
      <FeatureCard view={view} onSaved={onSaved} />
      <div className="card">
        <Usage view={view} />
      </div>
    </div>
  );
}

const originOf = (url: string) => {
  try {
    return new URL(url).origin;
  } catch {
    return null;
  }
};

/** Whether a key is saved for the address in these settings. */
const hasKey = (view: AiView, base_url: string) => view.key_set && view.key_origin !== null && originOf(base_url) === view.key_origin;

function Connection({ view, onSaved }: { view: AiView; onSaved: (v: AiView) => void }) {
  const t = useT();
  const [s, setS] = useState<AiSettings>(view.settings);
  const [key, setKey] = useState("");
  const [editKey, setEditKey] = useState(false);
  const [removeKey, setRemoveKey] = useState(false);
  const [models, setModels] = useState<string[]>([]);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState("");
  const preset = PRESETS.find((p) => p.id === s.preset) ?? PRESETS[PRESETS.length - 1];
  const custom = preset.id === "custom";
  const keySaved = hasKey(view, s.base_url) && !removeKey;
  const connected = hasKey(view, view.settings.base_url) && !!view.settings.model;
  const pick = (id: string) => {
    const p = PRESETS.find((x) => x.id === id)!;
    setModels([]);
    setMsg(null);
    setS(p.id === "custom" ? { ...s, preset: "custom" } : { ...s, preset: p.id, protocol: p.protocol, base_url: p.base_url, model: p.model });
  };
  // Only the connection fields come from this form; features keep their saved state.
  const merged = (): AiSettings => ({
    ...view.settings,
    preset: s.preset,
    protocol: s.protocol,
    base_url: s.base_url.trim(),
    model: s.model.trim(),
    max_tokens: s.max_tokens,
    timeout_s: s.timeout_s,
    daily_limit: s.daily_limit,
  });
  const body = () => ({ settings: merged(), api_key: removeKey ? "" : key.trim() || undefined });
  const dirty = key.trim() !== "" || removeKey || JSON.stringify(merged()) !== JSON.stringify(view.settings);
  const act = async (name: string, f: () => Promise<void>) => {
    setBusy(name);
    setMsg(null);
    try {
      await f();
    } catch (e) {
      setMsg({ ok: false, text: errorText(e) });
    } finally {
      setBusy("");
    }
  };
  const listModels = () =>
    act("models", async () => {
      const r = await api<{ models: string[] }>("POST", "/ai/models", body());
      setModels(r.models);
      setMsg({ ok: true, text: t("aiModelsFound", { n: r.models.length }) });
    });
  const testAndSave = (e: React.FormEvent) => {
    e.preventDefault();
    act("save", async () => {
      if (removeKey) {
        const v = await api<AiView>("PUT", "/ai/settings", { settings: { ...merged(), enabled: false }, api_key: "" });
        onSaved(v);
        setRemoveKey(false);
        setMsg({ ok: true, text: t("aiKeyRemoved") });
        return;
      }
      const r = await api<{ reply: string; ms: number }>("POST", "/ai/test", body());
      const v = await api<AiView>("PUT", "/ai/settings", body());
      onSaved(v);
      setS(v.settings);
      setKey("");
      setEditKey(false);
      setMsg({ ok: true, text: t("aiConnectedOk", { ms: r.ms }) });
    });
  };
  const showKeyInput = !keySaved || editKey;
  return (
    <form className="card ai-step" onSubmit={testAndSave} autoComplete="off">
      <div className="row-between">
        <h3>
          <span className="step-no">1</span>
          {t("aiStepConnect")}
        </h3>
        <span className={connected ? "chip ok" : "chip"}>{connected ? t("aiConnectedAs", { m: view.settings.model }) : t("aiNotConnected")}</span>
      </div>

      <label>
        {t("aiPreset")}
        <select value={preset.id} onChange={(e) => pick(e.target.value)}>
          {PRESETS.map((p) => (
            <option key={p.id} value={p.id}>
              {p.id === "custom" ? t("aiCustom") : p.name}
            </option>
          ))}
        </select>
      </label>

      {custom && (
        <div className="grid">
          <label>
            {t("aiProtocol")}
            <select value={s.protocol} onChange={(e) => setS({ ...s, protocol: e.target.value as AiProtocol })}>
              <option value="openai">{t("aiProtoOpenai")}</option>
              <option value="anthropic">{t("aiProtoAnthropic")}</option>
              <option value="gemini">{t("aiProtoGemini")}</option>
            </select>
          </label>
          <label className="wide">
            {t("aiBaseUrl")}
            <input value={s.base_url} onChange={(e) => setS({ ...s, base_url: e.target.value })} spellCheck={false} placeholder="https://…" required />
            <small className="muted">{t(`aiUrlHint_${s.protocol}`)}</small>
          </label>
        </div>
      )}

      <div className="grid">
        <label>
          {t("aiApiKey")}
          {showKeyInput ? (
            <input type="password" value={key} onChange={(e) => setKey(e.target.value)} placeholder={t("aiKeyPlaceholder")} autoComplete="new-password" required={!keySaved} />
          ) : (
            <div className="key-saved">
              <span>✓ {t("aiKeySavedShort")}</span>
              <button type="button" className="link" onClick={() => setEditKey(true)}>
                {t("aiChangeKey")}
              </button>
              <button type="button" className="link danger" onClick={() => setRemoveKey(true)}>
                {t("aiRemoveKey")}
              </button>
            </div>
          )}
          <small className="muted">
            {removeKey ? (
              <span className="warn">{t("aiKeyWillRemove")}</span>
            ) : view.key_set && !hasKey(view, s.base_url) ? (
              <span className="warn">{t("aiKeyOtherOrigin")}</span>
            ) : (
              preset.keyUrl && (
                <a href={preset.keyUrl} target="_blank" rel="noreferrer noopener">
                  {t("aiGetKey")} ↗
                </a>
              )
            )}
          </small>
        </label>
        <label>
          {t("aiModel")}
          <input value={s.model} onChange={(e) => setS({ ...s, model: e.target.value })} list="ai-models" spellCheck={false} required />
          <datalist id="ai-models">
            {models.map((m) => (
              <option key={m} value={m} />
            ))}
          </datalist>
          <small>
            <button type="button" className="link" onClick={listModels} disabled={!!busy || (!keySaved && !key.trim())}>
              {busy === "models" ? t("checking") : t("aiListModels")}
            </button>
          </small>
        </label>
      </div>

      <details>
        <summary className="muted">{t("aiAdvanced")}</summary>
        <div className="grid">
          {!custom && (
            <label className="wide">
              {t("aiBaseUrl")}
              <input value={s.base_url} readOnly className="muted" />
              <small className="muted">{t("aiUrlFromPreset")}</small>
            </label>
          )}
          <label>
            {t("aiMaxTokens")}
            <input type="number" min="0" value={s.max_tokens} onChange={(e) => setS({ ...s, max_tokens: Number(e.target.value) })} />
            <small className="muted">{t("aiMaxTokensHint")}</small>
          </label>
          <label>
            {t("aiTimeout")}
            <input type="number" min="10" max="600" value={s.timeout_s} onChange={(e) => setS({ ...s, timeout_s: Number(e.target.value) })} />
          </label>
          <label>
            {t("aiDailyLimit")}
            <input type="number" min="0" value={s.daily_limit} onChange={(e) => setS({ ...s, daily_limit: Number(e.target.value) })} />
            <small className="muted">{t("aiDailyLimitHint")}</small>
          </label>
        </div>
      </details>

      {msg && <p className={msg.ok ? "ok" : "error"}>{msg.text}</p>}
      <div className="inline">
        <button className={connected && !dirty ? "secondary" : undefined} disabled={!!busy}>
          {busy === "save" ? t("aiTesting") : removeKey ? t("aiRemoveKeyConfirm") : connected && !dirty ? t("aiRetest") : t("aiTestSave")}
        </button>
        {dirty && (
          <button
            type="button"
            className="link"
            onClick={() => {
              setS(view.settings);
              setKey("");
              setEditKey(false);
              setRemoveKey(false);
              setMsg(null);
            }}
          >
            {t("aiDiscard")}
          </button>
        )}
      </div>
    </form>
  );
}

function FeatureCard({ view, onSaved }: { view: AiView; onSaved: (v: AiView) => void }) {
  const t = useT();
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState("");
  const [weekly, setWeekly] = useState("");
  const [note, setNote] = useState("");
  const s = view.settings;
  const connected = hasKey(view, s.base_url) && !!s.model;
  // Each change is saved at once; AI is on while any feature is on.
  const save = async (next: AiSettings, what: string) => {
    setErr("");
    setBusy(what);
    try {
      const enabled = Object.values(next.features).some(Boolean);
      onSaved(await api<AiView>("PUT", "/ai/settings", { settings: { ...next, enabled } }));
      setNote(what);
      setTimeout(() => setNote((n) => (n === what ? "" : n)), 1500);
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy("");
    }
  };
  const runWeekly = async (send: boolean) => {
    setErr("");
    setBusy("weekly");
    try {
      const r = await api<{ title: string; text: string; delivered: number }>("POST", "/ai/weekly", { send });
      setWeekly(`${r.title}\n\n${r.text}${send ? `\n\n${t("reportSent", { n: r.delivered })}` : ""}`);
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy("");
    }
  };
  return (
    <div className="card ai-step">
      <h3>
        <span className="step-no">2</span>
        {t("aiStepFeatures")}
      </h3>
      <p className="muted small">{t("aiPrivacy")}</p>
      {!connected && <p className="notice">{t("aiConnectFirst")}</p>}
      <div className="ai-features">
        {FEATURES.map((f) => {
          const on = s.enabled && s.features[f];
          return (
            <div key={f} className={connected ? "ai-feature" : "ai-feature off"}>
              <label className="toggle-row">
                <span>
                  <strong>{t(`aiF_${f}`)}</strong>
                  <span className="muted small block">{t(`aiF_${f}_desc`)}</span>
                </span>
                <span className="inline">
                  {note === f && <span className="ok small">{t("aiAutoSaved")}</span>}
                  <input
                    type="checkbox"
                    className="switch"
                    checked={on}
                    disabled={!connected || busy === f}
                    onChange={(e) => {
                      // Turning one on while AI was off starts from a clean slate, so no old switch comes back with it.
                      const base = s.enabled ? s.features : { ask: false, rule_coach: false, precedent: false, mind: false, trade_review: false, daily_note: false, weekly_review: false, alert_advice: false };
                      save({ ...s, features: { ...base, [f]: e.target.checked } }, f);
                    }}
                  />
                </span>
              </label>
              {f === "weekly_review" && on && (
                <div className="inline feature-extra">
                  <label className="inline-label">
                    {t("aiWeeklyDay")}
                    <select value={s.weekly_day} onChange={(e) => save({ ...s, weekly_day: Number(e.target.value) }, f)}>
                      {[1, 2, 3, 4, 5, 6, 7].map((d) => (
                        <option key={d} value={d}>
                          {t(`wd_${d}`)}
                        </option>
                      ))}
                    </select>
                  </label>
                  <button type="button" className="link" disabled={!!busy} onClick={() => runWeekly(false)}>
                    {busy === "weekly" ? t("aiWriting") : t("aiWeeklyPreview")}
                  </button>
                  <button type="button" className="link" disabled={!!busy} onClick={() => runWeekly(true)}>
                    {t("aiWeeklySend")}
                  </button>
                </div>
              )}
              {f === "alert_advice" && on && (
                <div className="inline feature-extra">
                  <label className="inline-label">
                    {t("aiAlertLimit")}
                    <input
                      type="number"
                      min="0"
                      defaultValue={s.alert_hourly_limit}
                      onBlur={(e) => {
                        const n = Number(e.target.value);
                        if (n !== s.alert_hourly_limit) save({ ...s, alert_hourly_limit: n }, f);
                      }}
                    />
                  </label>
                </div>
              )}
            </div>
          );
        })}
      </div>
      {weekly && <pre className="report">{weekly}</pre>}
      {err && <p className="error">{err}</p>}
    </div>
  );
}

function Usage({ view }: { view: AiView }) {
  const t = useT();
  const rows = view.usage.last_30_days;
  return (
    <div className="ai-usage">
      <h3>{t("aiUsage")}</h3>
      <p className="muted small">{t("aiUsageToday", { n: view.usage.today_requests, limit: view.settings.daily_limit || "∞" })}</p>
      {rows.length > 0 && (
        <table>
          <thead>
            <tr>
              <th>{t("aiFeature")}</th>
              <th className="r">{t("aiRequests")}</th>
              <th className="r">{t("aiTokensIn")}</th>
              <th className="r">{t("aiTokensOut")}</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.feature}>
                <td>{t(`aiF_${r.feature}`)}</td>
                <td className="r">{r.requests}</td>
                <td className="r">{r.input_tokens.toLocaleString()}</td>
                <td className="r">{r.output_tokens.toLocaleString()}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

// ---------- trade detail ----------

export type FillMark = { ts: number; px: number; side: "buy" | "sell" };

/** Fills and the AI review of one trade. `chart` draws the trade's chart with the fills marked on it. */
export function TradeDetail({ account, tradeKey, reviewOn, chart }: { account: number; tradeKey: string; reviewOn: boolean; chart?: (marks: FillMark[] | undefined) => ReactNode }) {
  const t = useT();
  const lang = useLang();
  const [fills, setFills] = useState<FillView[] | null>(null);
  const [note, setNote] = useState<AiNote | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const q = `account=${account}&key=${encodeURIComponent(tradeKey)}`;
  useEffect(() => {
    api<{ fills: FillView[] }>("GET", `/trade/fills?${q}&tz=${-new Date().getTimezoneOffset()}`).then((r) => setFills(r.fills), (e) => setErr(errorText(e)));
    if (reviewOn) api<AiNote | null>("GET", `/ai/review?${q}&lang=${lang}`).then(setNote, () => {});
  }, [q, lang, reviewOn]);
  const review = async () => {
    setBusy(true);
    setErr("");
    try {
      setNote(await api<AiNote>("POST", "/ai/review", { account, key: tradeKey, lang }));
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const marks = useMemo(() => fills?.map((f) => ({ ts: f.ts, px: f.px, side: f.side === "sell" ? ("sell" as const) : ("buy" as const) })), [fills]);
  return (
    <>
    {chart?.(marks)}
    <div className="trade-detail">
      <div className="fills">
        <h4>{t("fillsTitle")}</h4>
        {fills === null ? null : fills.length === 0 ? (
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
      {reviewOn && (
        <div className="review">
          <div className="row-between">
            <h4>{t("aiReview")}</h4>
            <button className="secondary" onClick={review} disabled={busy}>
              {busy ? t("aiWriting") : note ? t("aiReviewAgain") : t("aiReviewWrite")}
            </button>
          </div>
          {note ? (
            <>
              <Markdown text={note.text} />
              <p className="muted small">
                {note.model} · {dateTime(note.created_at)}
              </p>
            </>
          ) : (
            !busy && <p className="muted small">{t("aiReviewHint")}</p>
          )}
        </div>
      )}
      {err && <p className="error">{err}</p>}
    </div>
    </>
  );
}

// ---------- MCP connector ----------

type McpView = { enabled: boolean; token_set: boolean; token_created_at: number | null; calls_30_days: number; last_used_at: number | null; token?: string };

function McpCard() {
  const t = useT();
  const [v, setV] = useState<McpView | null>(null);
  const [token, setToken] = useState("");
  const [err, setErr] = useState("");
  const [copied, setCopied] = useState("");
  useEffect(() => {
    api<McpView>("GET", "/mcp").then(setV, (e) => setErr(errorText(e)));
  }, []);
  if (!v) return err ? <p className="error">{err}</p> : null;
  const url = `${location.origin}/mcp`;
  const run = async (f: () => Promise<McpView>) => {
    setErr("");
    try {
      const r = await f();
      setV(r);
      if (r.token) setToken(r.token);
    } catch (e) {
      setErr(errorText(e));
    }
  };
  const copy = (what: string, text: string) => {
    navigator.clipboard?.writeText(text).then(() => {
      setCopied(what);
      setTimeout(() => setCopied(""), 1500);
    });
  };
  const fresh = () => {
    if (v.token_set && !confirm(t("mcpReplaceConfirm"))) return;
    run(() => api<McpView>("POST", "/mcp/token"));
  };
  return (
    <div className="card mcp">
      <h3>{t("mcpTitle")}</h3>
      <p className="muted small">{t("mcpIntro")}</p>
      <label className="toggle-row mcp-toggle">
        <span>
          <strong>{t("mcpEnable")}</strong>
          <span className="muted small block">{t("mcpPrivacy")}</span>
        </span>
        <input type="checkbox" className="switch" checked={v.enabled} onChange={(e) => run(() => api<McpView>("PUT", "/mcp", { enabled: e.target.checked }))} />
      </label>
      {v.enabled && (
        <>
          <div className="mcp-field">
            <span className="muted small">{t("mcpUrl")}</span>
            <code>{url}</code>
            <button type="button" className="link" onClick={() => copy("url", url)}>
              {copied === "url" ? t("mcpCopied") : t("mcpCopy")}
            </button>
          </div>
          <div className="mcp-field">
            <span className="muted small">{t("mcpToken")}</span>
            {token ? (
              <>
                <code>{token}</code>
                <button type="button" className="link" onClick={() => copy("token", token)}>
                  {copied === "token" ? t("mcpCopied") : t("mcpCopy")}
                </button>
              </>
            ) : (
              <span>{v.token_set ? t("mcpTokenSet", { at: v.token_created_at ? dateTime(v.token_created_at) : "" }) : t("mcpNoToken")}</span>
            )}
            <button type="button" className="link" onClick={fresh}>
              {v.token_set ? t("mcpNewToken") : t("mcpCreateToken")}
            </button>
            {v.token_set && (
              <button type="button" className="link danger" onClick={() => { setToken(""); run(() => api<McpView>("DELETE", "/mcp/token")); }}>
                {t("mcpRevoke")}
              </button>
            )}
          </div>
          {token && <p className="warn small">{t("mcpShownOnce")}</p>}
          <details>
            <summary>{t("mcpHowClaude")}</summary>
            <ol className="small">
              <li>{t("mcpClaude1")}</li>
              <li>{t("mcpClaude2", { url })}</li>
              <li>{t("mcpClaude3")}</li>
              <li>{t("mcpClaude4")}</li>
            </ol>
          </details>
          <details>
            <summary>{t("mcpHowGrok")}</summary>
            <ol className="small">
              <li>{t("mcpGrok1")}</li>
              <li>{t("mcpGrok2", { url })}</li>
              <li>{t("mcpGrok3")}</li>
            </ol>
          </details>
          <p className="muted small">{t("mcpUrlToken", { url })}</p>
          <p className="muted small">
            {t("mcpUsage", { n: v.calls_30_days })}
            {v.last_used_at ? ` · ${t("mcpLastUsed", { at: dateTime(v.last_used_at) })}` : ""}
          </p>
        </>
      )}
      {err && <p className="error">{err}</p>}
    </div>
  );
}
