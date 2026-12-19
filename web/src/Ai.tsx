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

const FEATURES: (keyof AiFeatures)[] = ["ask", "trade_review", "daily_note", "weekly_review", "alert_advice"];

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
  const [tab, setTab] = useState<"ask" | "settings" | null>(null);
  useEffect(() => {
    if (view && tab === null) setTab(view.settings.enabled && view.settings.features.ask ? "ask" : "settings");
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
          <button className={tab === "settings" ? "on" : ""} onClick={() => setTab("settings")}>
            {t("aiTabSettings")}
          </button>
        </div>
      </div>
      {tab === "ask" ? (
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

function Chat() {
  const t = useT();
  const lang = useLang();
  const [turns, setTurns] = useState<(ChatTurn & { meta?: AiAnswer })[]>(() => {
    try {
      return JSON.parse(sessionStorage.getItem(CHAT_KEY) ?? "[]");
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
    sessionStorage.setItem(CHAT_KEY, JSON.stringify(turns));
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
      const a = await askStream({ messages: next.map(({ role, content }) => ({ role, content })), lang }, ctl.signal, (l) =>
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
  const examples = [t("aiEx1"), t("aiEx2"), t("aiEx3"), t("aiEx4")];
  return (
    <div className="card chat">
      {turns.length === 0 ? (
        <div className="chat-empty">
          <p className="muted">{t("aiAskHint")}</p>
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
              {m.meta && (
                <div className="muted small">
                  {m.meta.tools_used.length > 0 && t("aiLookedUp", { n: m.meta.tools_used.length })}
                  {m.meta.truncated && ` · ${t("aiTruncated")}`}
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
          placeholder={t("aiPlaceholder")}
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
      <p className="muted small">{t("aiDisclaimer")}</p>
    </div>
  );
}

// ---------- settings ----------

function Settings({ view, onSaved }: { view: AiView; onSaved: (v: AiView) => void }) {
  const t = useT();
  const [s, setS] = useState<AiSettings>(view.settings);
  const [key, setKey] = useState("");
  const [removeKey, setRemoveKey] = useState(false);
  const [models, setModels] = useState<string[]>([]);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState("");
  const [weekly, setWeekly] = useState("");
  const preset = PRESETS.find((p) => p.id === s.preset) ?? PRESETS[PRESETS.length - 1];
  const sameOrigin = (() => {
    try {
      return view.key_origin !== null && new URL(s.base_url).origin === view.key_origin;
    } catch {
      return false;
    }
  })();
  const keyState = removeKey ? "remove" : key.trim() ? "new" : view.key_set && sameOrigin ? "saved" : "none";
  const set = <K extends keyof AiSettings>(k: K, v: AiSettings[K]) => setS({ ...s, [k]: v });
  const pick = (id: string) => {
    const p = PRESETS.find((x) => x.id === id)!;
    setModels([]);
    setS(p.id === "custom" ? { ...s, preset: "custom" } : { ...s, preset: p.id, protocol: p.protocol, base_url: p.base_url, model: p.model });
  };
  const body = () => ({ settings: s, api_key: removeKey ? "" : key.trim() || undefined });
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
  const test = () =>
    act("test", async () => {
      const r = await api<{ reply: string; ms: number }>("POST", "/ai/test", body());
      setMsg({ ok: true, text: t("aiTestOk", { ms: r.ms, reply: r.reply }) });
    });
  const listModels = () =>
    act("models", async () => {
      const r = await api<{ models: string[] }>("POST", "/ai/models", body());
      setModels(r.models);
      setMsg({ ok: true, text: t("aiModelsFound", { n: r.models.length }) });
    });
  const save = (e: React.FormEvent) => {
    e.preventDefault();
    act("save", async () => {
      const v = await api<AiView>("PUT", "/ai/settings", body());
      onSaved(v);
      setS(v.settings);
      setKey("");
      setRemoveKey(false);
      setMsg({ ok: true, text: t("saved") });
    });
  };
  const runWeekly = (send: boolean) =>
    act("weekly", async () => {
      const r = await api<{ title: string; text: string; delivered: number }>("POST", "/ai/weekly", { send });
      setWeekly(`${r.title}\n\n${r.text}`);
      if (send) setMsg({ ok: true, text: t("reportSent", { n: r.delivered }) });
    });
  const saved = JSON.stringify(view.settings) === JSON.stringify(s) && keyState !== "new" && keyState !== "remove";
  return (
    <form className="card ai-settings" onSubmit={save} autoComplete="off">
      <label className="check big">
        <input type="checkbox" checked={s.enabled} onChange={(e) => set("enabled", e.target.checked)} />
        <span>
          <strong>{t("aiEnable")}</strong>
          <span className="muted small block">{t("aiPrivacy")}</span>
        </span>
      </label>

      <h3>{t("aiProvider")}</h3>
      <div className="grid">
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
        <label>
          {t("aiProtocol")}
          <select value={s.protocol} onChange={(e) => setS({ ...s, protocol: e.target.value as AiProtocol, preset: "custom" })}>
            <option value="openai">{t("aiProtoOpenai")}</option>
            <option value="anthropic">{t("aiProtoAnthropic")}</option>
            <option value="gemini">{t("aiProtoGemini")}</option>
          </select>
        </label>
        <label className="wide">
          {t("aiBaseUrl")}
          <input value={s.base_url} onChange={(e) => setS({ ...s, base_url: e.target.value, preset: s.preset === preset.id && e.target.value !== preset.base_url ? "custom" : s.preset })} spellCheck={false} placeholder="https://…" required />
          <small className="muted">{t(`aiUrlHint_${s.protocol}`)}</small>
        </label>
        <label>
          {t("aiApiKey")}
          <input
            type="password"
            value={key}
            onChange={(e) => {
              setKey(e.target.value);
              setRemoveKey(false);
            }}
            placeholder={keyState === "saved" ? t("aiKeySaved") : ""}
            autoComplete="new-password"
          />
          <small className="muted">
            {preset.keyUrl && (
              <a href={preset.keyUrl} target="_blank" rel="noreferrer noopener">
                {t("aiGetKey")}
              </a>
            )}
            {view.key_set && !sameOrigin && !key && <span className="warn"> {t("aiKeyOtherOrigin")}</span>}
            {view.key_set && !removeKey && (
              <button type="button" className="link danger" onClick={() => { setRemoveKey(true); setKey(""); }}>
                {t("aiRemoveKey")}
              </button>
            )}
            {removeKey && <span className="warn"> {t("aiKeyWillRemove")}</span>}
          </small>
        </label>
        <label>
          {t("aiModel")}
          <input value={s.model} onChange={(e) => set("model", e.target.value)} list="ai-models" spellCheck={false} required />
          <datalist id="ai-models">
            {models.map((m) => (
              <option key={m} value={m} />
            ))}
          </datalist>
          <small>
            <button type="button" className="link" onClick={listModels} disabled={!!busy}>
              {busy === "models" ? t("checking") : t("aiListModels")}
            </button>
          </small>
        </label>
      </div>
      <details>
        <summary className="muted">{t("aiAdvanced")}</summary>
        <div className="grid">
          <label>
            {t("aiMaxTokens")}
            <input type="number" min="0" value={s.max_tokens} onChange={(e) => set("max_tokens", Number(e.target.value))} />
            <small className="muted">{t("aiMaxTokensHint")}</small>
          </label>
          <label>
            {t("aiTimeout")}
            <input type="number" min="10" max="600" value={s.timeout_s} onChange={(e) => set("timeout_s", Number(e.target.value))} />
          </label>
          <label>
            {t("aiDailyLimit")}
            <input type="number" min="0" value={s.daily_limit} onChange={(e) => set("daily_limit", Number(e.target.value))} />
            <small className="muted">{t("aiDailyLimitHint")}</small>
          </label>
        </div>
      </details>
      <div className="inline">
        <button type="button" className="secondary" onClick={test} disabled={!!busy}>
          {busy === "test" ? t("checking") : t("aiTest")}
        </button>
      </div>

      <h3>{t("aiFeatures")}</h3>
      <div className="feature-list">
        {FEATURES.map((f) => (
          <div key={f} className="feature">
            <label className="check">
              <input type="checkbox" checked={s.features[f]} disabled={!s.enabled} onChange={(e) => set("features", { ...s.features, [f]: e.target.checked })} />
              <span>
                <strong>{t(`aiF_${f}`)}</strong>
                <span className="muted small block">{t(`aiF_${f}_desc`)}</span>
              </span>
            </label>
            {f === "weekly_review" && s.features.weekly_review && s.enabled && (
              <div className="inline feature-extra">
                <label className="inline-label">
                  {t("aiWeeklyDay")}
                  <select value={s.weekly_day} onChange={(e) => set("weekly_day", Number(e.target.value))}>
                    {[1, 2, 3, 4, 5, 6, 7].map((d) => (
                      <option key={d} value={d}>
                        {t(`wd_${d}`)}
                      </option>
                    ))}
                  </select>
                </label>
                <button type="button" className="link" disabled={!saved || !!busy} onClick={() => runWeekly(false)} title={saved ? undefined : t("aiSaveFirst")}>
                  {busy === "weekly" ? t("aiWriting") : t("aiWeeklyPreview")}
                </button>
                <button type="button" className="link" disabled={!saved || !!busy} onClick={() => runWeekly(true)}>
                  {t("aiWeeklySend")}
                </button>
              </div>
            )}
            {f === "alert_advice" && s.features.alert_advice && s.enabled && (
              <div className="inline feature-extra">
                <label className="inline-label">
                  {t("aiAlertLimit")}
                  <input type="number" min="0" value={s.alert_hourly_limit} onChange={(e) => set("alert_hourly_limit", Number(e.target.value))} />
                </label>
              </div>
            )}
          </div>
        ))}
      </div>
      {weekly && <pre className="report">{weekly}</pre>}
      {msg && <p className={msg.ok ? "ok" : "error"}>{msg.text}</p>}
      <button disabled={!!busy}>{busy === "save" ? t("checking") : t("save")}</button>

      <Usage view={view} />
    </form>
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
      <label className="check big">
        <input type="checkbox" checked={v.enabled} onChange={(e) => run(() => api<McpView>("PUT", "/mcp", { enabled: e.target.checked }))} />
        <span>
          <strong>{t("mcpEnable")}</strong>
          <span className="muted small block">{t("mcpPrivacy")}</span>
        </span>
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
