// The AI page: a shell for the AI plugins. Its tabs come from the `ai.tab` slot (问答 ai.chat, 定制规则 ai.coach,
// 前车之鉴 ai.precedent, 心态 ai.mind, then any other plugin's), and its settings tab holds the model connection
// (the app's, /api/kernel/llm), each feature's switch (`settings.section` contributions keyed "ai.feature"), the
// usage and the MCP connector (key "ai.mcp").
import { Slot, usePluginHost, useSlotList, type Contribution } from "@sealpilot/plugin-client/host";
import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import "./ai.css";
import { checkConnection, PROVIDER_MARKS, usedShare, type ConnField } from "./aiForm";
import { api, errorText, type AiProtocol, type AiSettings, type AiView } from "./api";
import { useT } from "./i18n";
import { IconAlertCircle, IconChat, IconCheck, IconChevron, IconEye, IconEyeOff, IconGear, IconHeart, IconHistory, IconSliders, IconSpark } from "./icons";
import { usePlugins } from "./plugins/host";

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


export function useAiView() {
  const [view, setView] = useState<AiView | null>(null);
  const [err, setErr] = useState("");
  const load = () => {
    setErr("");
    api<AiView>("GET", "/kernel/llm").then(setView, (e) => setErr(errorText(e)));
  };
  useEffect(load, []);
  return [view, setView, err, load] as const;
}

/** A tab: a plugin's `ai.tab` contribution as "<plugin>/<key>", or the settings. */
type Tab = string;
const SETTINGS = "settings";
const tabOf = (c: Contribution) => `${c.pluginId}/${c.key}`;
// Tabs other pages ask for by their old names.
const OLD_TABS: Record<string, string> = { ask: "ai.chat/ask", rules: "ai.coach/coach", precedent: "ai.precedent/precedent", mind: "ai.mind/mind" };
const TAB_ICONS: Record<string, () => ReactNode> = { ask: IconChat, coach: IconSliders, precedent: IconHistory, mind: IconHeart };

const connectedOf = (view: AiView) => hasKey(view, view.settings.base_url) && !!view.settings.model;

export function AiPage() {
  const t = useT();
  const [view, setView, loadErr, reload] = useAiView();
  const { loaded } = usePlugins();
  const [tab, setTab] = useState<Tab | null>(null);
  const [rev, setRev] = useState(0);
  const host = usePluginHost();
  const tabs = useSlotList("ai.tab");
  useEffect(() => {
    if (!view || tab !== null) return;
    // Another page can ask for a tab (the rules page opens the coach, the Live page's banner the calm-down chat).
    const want = sessionStorage.getItem("sealpilot.aiTab");
    sessionStorage.removeItem("sealpilot.aiTab");
    if (want) setTab(OLD_TABS[want] ?? want);
    else setTab(view.settings.enabled && view.settings.features.ask ? "ai.chat/ask" : SETTINGS);
  }, [view, tab]);
  useEffect(() => {
    // A plugin's tab asks for another one ("open the settings").
    const go = (e: Event) => setTab(String((e as CustomEvent).detail));
    window.addEventListener("sealpilot:ai-tab", go);
    return () => window.removeEventListener("sealpilot:ai-tab", go);
  }, []);
  if (loadErr && !view)
    return (
      <section className="ai-page">
        <AiHeader view={null} onSettings={() => {}} />
        <div className="ai-load-error" role="alert">
          <IconAlertCircle />
          <div>
            <strong>{t("aiLoadFailed")}</strong>
            <p className="small">{loadErr}</p>
          </div>
          <button className="secondary" onClick={reload}>
            {t("aiRetry")}
          </button>
        </div>
      </section>
    );
  if (!view || !tab || !loaded)
    return (
      <section className="ai-page" aria-busy="true">
        <AiHeader view={view} onSettings={() => {}} />
        <div className="ai-tabs-skel">
          {[64, 88, 80, 56, 60].map((w, i) => (
            <span key={i} className="ai-skel-line" style={{ width: w }} />
          ))}
        </div>
        <div className="card ai-skel-block">
          <span className="ai-skel-line" style={{ width: "36%", height: 14 }} />
          <span className="ai-skel-line" style={{ width: "92%" }} />
          <span className="ai-skel-line" style={{ width: "70%" }} />
        </div>
      </section>
    );
  const current = tabs.find((c) => tabOf(c) === tab);
  const saved = (v: AiView) => {
    setView(v);
    setRev((n) => n + 1);
  };
  const items = [...tabs.map((c) => ({ id: tabOf(c), label: host.slotLabel(c), Icon: TAB_ICONS[c.key] ?? IconSpark })), { id: SETTINGS, label: t("aiTabSettings"), Icon: IconGear }];
  return (
    <section className="ai-page">
      <AiHeader view={view} onSettings={() => setTab(SETTINGS)} />
      <TabBar items={items} active={current ? tab : SETTINGS} onPick={setTab} />
      <div className="ai-panel" role="tabpanel" key={current ? tab : SETTINGS}>
        {current ? (
          <Slot name="ai.tab" filter={(c) => c === current} />
        ) : (
          <>
            <Settings view={view} onSaved={saved} rev={rev} />
            <Slot name="settings.section" filter={(c) => c.key === "ai.mcp"} />
          </>
        )}
      </div>
    </section>
  );
}

/** Title, what the page is for, and the model it talks to (a link to the settings). */
function AiHeader({ view, onSettings }: { view: AiView | null; onSettings: () => void }) {
  const t = useT();
  const connected = view ? connectedOf(view) : false;
  const preset = view ? PRESETS.find((p) => p.id === view.settings.preset) : undefined;
  return (
    <header className="ai-header">
      <div className="ai-header-text">
        <h2>{t("aiTitle")}</h2>
        <p className="muted">{t("aiIntro")}</p>
      </div>
      {view ? (
        <button type="button" className={connected ? "ai-status is-on" : "ai-status"} onClick={onSettings} title={t("aiStatusOpen")}>
          <span className="ai-status-dot" aria-hidden="true" />
          <span className="ai-status-text">
            <span className="ai-status-label">{connected ? t("aiStatusOn") : t("aiNotConnected")}</span>
            <strong>{connected ? view.settings.model : t("aiStatusSetUp")}</strong>
            {connected && preset && preset.id !== "custom" && <span className="ai-status-sub">{preset.name}</span>}
          </span>
          <IconGear />
        </button>
      ) : (
        <span className="ai-status ai-status-skel" aria-hidden="true">
          <span className="ai-skel-line" style={{ width: 120 }} />
        </span>
      )}
    </header>
  );
}

/** Underline tabs with a sliding indicator; on a phone the row scrolls sideways and keeps the current tab in view. */
function TabBar({ items, active, onPick }: { items: { id: string; label: string; Icon: () => ReactNode }[]; active: string; onPick: (id: string) => void }) {
  const t = useT();
  const bar = useRef<HTMLDivElement>(null);
  const [ind, setInd] = useState<{ x: number; w: number } | null>(null);
  useLayoutEffect(() => {
    const el = bar.current?.querySelector<HTMLButtonElement>(`[data-tab="${CSS.escape(active)}"]`);
    if (!el || !bar.current) return;
    const place = () => setInd({ x: el.offsetLeft, w: el.offsetWidth });
    place();
    const ro = typeof ResizeObserver === "function" ? new ResizeObserver(place) : null;
    ro?.observe(bar.current);
    const box = bar.current;
    if (box.scrollWidth > box.clientWidth) box.scrollTo({ left: el.offsetLeft - (box.clientWidth - el.offsetWidth) / 2, behavior: "smooth" });
    return () => ro?.disconnect();
  }, [active, items.length]);
  const key = (e: KeyboardEvent<HTMLDivElement>) => {
    const i = items.findIndex((x) => x.id === active);
    const next = e.key === "ArrowRight" ? i + 1 : e.key === "ArrowLeft" ? i - 1 : e.key === "Home" ? 0 : e.key === "End" ? items.length - 1 : null;
    if (next === null) return;
    e.preventDefault();
    const id = items[(next + items.length) % items.length].id;
    onPick(id);
    bar.current?.querySelector<HTMLButtonElement>(`[data-tab="${CSS.escape(id)}"]`)?.focus();
  };
  return (
    <div className="ai-tabs-wrap">
      <div className="ai-tabs" role="tablist" aria-label={t("aiTitle")} ref={bar} onKeyDown={key}>
        {items.map(({ id, label, Icon }) => (
          <button
            key={id}
            type="button"
            role="tab"
            data-tab={id}
            aria-selected={id === active}
            tabIndex={id === active ? 0 : -1}
            className={[id === active ? "on" : "", id === SETTINGS ? "ai-tab-settings" : ""].filter(Boolean).join(" ")}
            onClick={() => onPick(id)}
          >
            <Icon />
            <span>{label}</span>
          </button>
        ))}
        {ind && <span className="ai-tabs-ind" style={{ transform: `translateX(${ind.x}px)`, width: ind.w }} aria-hidden="true" />}
      </div>
    </div>
  );
}

// ---------- settings ----------

/** The model connection is saved together, after a successful test; features save as soon as they are switched. */
function Settings({ view, onSaved, rev }: { view: AiView; onSaved: (v: AiView) => void; rev: number }) {
  return (
    <div className="ai-settings">
      <Connection view={view} onSaved={onSaved} />
      <FeatureCard view={view} rev={rev} />
      <Usage view={view} />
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

const hostOf = (url: string) => {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
};

function Mark({ id }: { id: string }) {
  const m = PROVIDER_MARKS[id] ?? PROVIDER_MARKS.custom;
  return (
    <span className={m.mark.length > 2 ? "ai-mark small" : "ai-mark"} style={{ ["--mark-h" as string]: m.hue }} aria-hidden="true">
      {m.mark}
    </span>
  );
}

type TestState = { kind: "idle" } | { kind: "testing" } | { kind: "ok"; text: string } | { kind: "error"; text: string };

function Connection({ view, onSaved }: { view: AiView; onSaved: (v: AiView) => void }) {
  const t = useT();
  const [s, setS] = useState<AiSettings>(view.settings);
  const [key, setKey] = useState("");
  const [showKey, setShowKey] = useState(false);
  const [editKey, setEditKey] = useState(false);
  const [removeKey, setRemoveKey] = useState(false);
  const [models, setModels] = useState<string[]>([]);
  const [listing, setListing] = useState<{ ok: boolean; text: string } | null>(null);
  const [test, setTest] = useState<TestState>({ kind: "idle" });
  const [busy, setBusy] = useState("");
  const [touched, setTouched] = useState<Partial<Record<ConnField, boolean>>>({});
  const connected = connectedOf(view);
  const [choosing, setChoosing] = useState(!connected);
  const preset = PRESETS.find((p) => p.id === s.preset) ?? PRESETS[PRESETS.length - 1];
  const custom = preset.id === "custom";
  const keySaved = hasKey(view, s.base_url) && !removeKey;
  const check = checkConnection({ protocol: s.protocol, base_url: s.base_url, model: s.model, key, keySaved, removeKey });
  const pick = (id: string) => {
    const p = PRESETS.find((x) => x.id === id)!;
    setModels([]);
    setListing(null);
    setTest({ kind: "idle" });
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
  const listModels = async () => {
    setBusy("models");
    setListing(null);
    try {
      const r = await api<{ models: string[] }>("POST", "/kernel/llm/models", body());
      setModels(r.models);
      setListing({ ok: true, text: t("aiModelsFound", { n: r.models.length }) });
    } catch (e) {
      setListing({ ok: false, text: errorText(e) });
    } finally {
      setBusy("");
    }
  };
  const testAndSave = async (e?: React.FormEvent) => {
    e?.preventDefault();
    setTouched({ base_url: true, key: true, model: true });
    if (Object.keys(check.errors).length) {
      setTest({ kind: "idle" });
      return;
    }
    setBusy("save");
    setTest({ kind: "testing" });
    try {
      if (removeKey) {
        const v = await api<AiView>("PUT", "/kernel/llm", { settings: { ...merged(), enabled: false }, api_key: "" });
        onSaved(v);
        setRemoveKey(false);
        setChoosing(true);
        setTest({ kind: "ok", text: t("aiKeyRemoved") });
        return;
      }
      const r = await api<{ reply: string; ms: number }>("POST", "/kernel/llm/test", body());
      const v = await api<AiView>("PUT", "/kernel/llm", body());
      onSaved(v);
      setS(v.settings);
      setKey("");
      setShowKey(false);
      setEditKey(false);
      setChoosing(false);
      setTouched({});
      setTest({ kind: "ok", text: t("aiConnectedOk", { ms: r.ms }) });
    } catch (err) {
      setTest({ kind: "error", text: errorText(err) });
    } finally {
      setBusy("");
    }
  };
  const discard = () => {
    setS(view.settings);
    setKey("");
    setEditKey(false);
    setRemoveKey(false);
    setTest({ kind: "idle" });
    setListing(null);
    setTouched({});
    setChoosing(!connected);
  };
  const showKeyInput = !keySaved || editKey;
  const fieldErr = (f: ConnField) => (touched[f] && check.errors[f] ? t(check.errors[f]!) : null);
  const fieldWarn = (f: ConnField) => (touched[f] && !check.errors[f] && check.warnings[f] ? t(check.warnings[f]!) : null);
  const blur = (f: ConnField) => () => setTouched((x) => ({ ...x, [f]: true }));
  const label = (p: Preset) => (p.id === "custom" ? t("aiCustom") : p.name);
  return (
    <form className="card ai-step ai-connect" onSubmit={testAndSave} autoComplete="off" noValidate>
      <div className="ai-step-head">
        <span className={connected ? "step-no done" : "step-no"}>{connected ? <IconCheck /> : 1}</span>
        <div>
          <h3>{t("aiStepConnect")}</h3>
          <p className="muted small">{t("aiStepConnectHint")}</p>
        </div>
      </div>

      <fieldset className="ai-field">
        <legend>{t("aiPreset")}</legend>
        {choosing ? (
          <div className="ai-providers" role="radiogroup" aria-label={t("aiPreset")}>
            {PRESETS.map((p) => (
              <label key={p.id} className={p.id === preset.id ? "ai-provider on" : "ai-provider"}>
                <input type="radio" name="ai-preset" value={p.id} checked={p.id === preset.id} onChange={() => pick(p.id)} />
                <Mark id={p.id} />
                <span className="ai-provider-text">
                  <strong>{label(p)}</strong>
                  <span>{p.id === "custom" ? t("aiCustomHint") : t(`aiProtoShort_${p.protocol}`)}</span>
                </span>
                <span className="ai-provider-check" aria-hidden="true">
                  <IconCheck />
                </span>
              </label>
            ))}
          </div>
        ) : (
          <div className="ai-provider-picked">
            <Mark id={preset.id} />
            <span className="ai-provider-text">
              <strong>{label(preset)}</strong>
              <span>
                {t(`aiProtoShort_${s.protocol}`)} · {hostOf(s.base_url)}
              </span>
            </span>
            <button type="button" className="secondary" onClick={() => setChoosing(true)}>
              {t("aiChangeProvider")}
            </button>
          </div>
        )}
      </fieldset>

      {custom && (
        <div className="grid">
          <div className="ai-field wide">
            <span className="ai-label">{t("aiProtocol")}</span>
            <div className="ai-proto" role="radiogroup" aria-label={t("aiProtocol")}>
              {(["openai", "anthropic", "gemini"] as AiProtocol[]).map((p) => (
                <button key={p} type="button" role="radio" aria-checked={s.protocol === p} className={s.protocol === p ? "on" : ""} onClick={() => setS({ ...s, protocol: p })}>
                  <Mark id={p === "openai" ? "openai" : p === "anthropic" ? "claude" : "gemini"} />
                  {t(`aiProto${p[0].toUpperCase()}${p.slice(1)}`)}
                </button>
              ))}
            </div>
          </div>
          <Field label={t("aiBaseUrl")} error={fieldErr("base_url")} hint={t(`aiUrlHint_${s.protocol}`)} className="wide">
            {(id, describedBy) => (
              <input id={id} aria-describedby={describedBy} aria-invalid={!!fieldErr("base_url")} value={s.base_url} onChange={(e) => setS({ ...s, base_url: e.target.value })} onBlur={blur("base_url")} spellCheck={false} placeholder="https://…" inputMode="url" />
            )}
          </Field>
        </div>
      )}

      <div className="grid">
        <Field
          label={t("aiApiKey")}
          error={fieldErr("key")}
          warn={removeKey ? t("aiKeyWillRemove") : view.key_set && !hasKey(view, s.base_url) ? t("aiKeyOtherOrigin") : fieldWarn("key")}
          hint={
            preset.keyUrl ? (
              <a href={preset.keyUrl} target="_blank" rel="noreferrer noopener">
                {t("aiGetKey")} ↗
              </a>
            ) : undefined
          }
        >
          {(id, describedBy) =>
            showKeyInput ? (
              <div className="ai-key">
                <input
                  id={id}
                  aria-describedby={describedBy}
                  aria-invalid={!!fieldErr("key")}
                  type={showKey ? "text" : "password"}
                  value={key}
                  onChange={(e) => setKey(e.target.value)}
                  onBlur={blur("key")}
                  placeholder={t("aiKeyPlaceholder")}
                  autoComplete="new-password"
                  spellCheck={false}
                />
                <button type="button" className="ai-key-eye" onClick={() => setShowKey((x) => !x)} aria-label={showKey ? t("aiHideKey") : t("aiShowKey")} aria-pressed={showKey} title={showKey ? t("aiHideKey") : t("aiShowKey")}>
                  {showKey ? <IconEyeOff /> : <IconEye />}
                </button>
              </div>
            ) : (
              <div className={removeKey ? "key-saved removing" : "key-saved"} id={id}>
                <span className="key-dots" aria-hidden="true">
                  ••••••••••••
                </span>
                <span className="key-ok">
                  <IconCheck /> {t("aiKeySavedShort")}
                </span>
                <span className="spacer" />
                <button type="button" className="link" onClick={() => setEditKey(true)}>
                  {t("aiChangeKey")}
                </button>
                <button type="button" className="link danger" onClick={() => setRemoveKey(true)}>
                  {t("aiRemoveKeyShort")}
                </button>
              </div>
            )
          }
        </Field>
        <Field
          label={t("aiModel")}
          error={fieldErr("model")}
          hint={
            listing ? (
              <span className={listing.ok ? "ok" : "error"}>{listing.text}</span>
            ) : (
              <button type="button" className="link ai-inline-link" onClick={listModels} disabled={!!busy || (!keySaved && !key.trim())}>
                {busy === "models" && <span className="ai-spin" />}
                {busy === "models" ? t("checking") : t("aiListModels")}
              </button>
            )
          }
        >
          {(id, describedBy) => (
            <>
              <input id={id} aria-describedby={describedBy} aria-invalid={!!fieldErr("model")} value={s.model} onChange={(e) => setS({ ...s, model: e.target.value })} onBlur={blur("model")} list="ai-models" spellCheck={false} placeholder={t("aiModelPlaceholder")} />
              <datalist id="ai-models">
                {models.map((m) => (
                  <option key={m} value={m} />
                ))}
              </datalist>
            </>
          )}
        </Field>
      </div>

      <details className="ai-advanced">
        <summary>
          <IconChevron />
          {t("aiAdvanced")}
        </summary>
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

      {test.kind !== "idle" && (
        <div className={`ai-test is-${test.kind}`} role={test.kind === "error" ? "alert" : "status"} aria-live="polite">
          <span className="ai-test-icon">{test.kind === "testing" ? <span className="ai-spin" /> : test.kind === "ok" ? <IconCheck /> : <IconAlertCircle />}</span>
          <div>
            <strong>{test.kind === "testing" ? t("aiTestingTo", { host: hostOf(s.base_url) }) : test.kind === "ok" ? t("aiTestOkTitle") : t("aiTestFailTitle")}</strong>
            {test.kind !== "testing" && <p className="small">{test.text}</p>}
          </div>
          {test.kind === "error" && (
            <button type="button" className="secondary" onClick={() => testAndSave()}>
              {t("aiRetry")}
            </button>
          )}
        </div>
      )}
      <div className="ai-actions">
        <button className={["ai-busy-btn", connected && !dirty ? "secondary" : ""].filter(Boolean).join(" ")} disabled={!!busy} aria-busy={busy === "save" || undefined}>
          {busy === "save" && <span className="ai-spin" />}
          {busy === "save" ? t("aiTesting") : removeKey ? t("aiRemoveKeyConfirm") : connected && !dirty ? t("aiRetest") : t("aiTestSave")}
        </button>
        {dirty && (
          <button type="button" className="link" onClick={discard} disabled={!!busy}>
            {t("aiDiscard")}
          </button>
        )}
      </div>
    </form>
  );
}

/** A labelled control with one line under it: the error, else a warning, else the hint. */
function Field({ label, error, warn, hint, className, children }: { label: string; error?: string | null; warn?: ReactNode; hint?: ReactNode; className?: string; children: (id: string, describedBy: string) => ReactNode }) {
  const id = `ai${useId().replace(/:/g, "")}`;
  const note = `${id}-note`;
  return (
    <div className={["ai-field", error ? "has-error" : "", className].filter(Boolean).join(" ")}>
      <label className="ai-label" htmlFor={id}>
        {label}
      </label>
      {children(id, note)}
      <small id={note} className={error ? "ai-note error" : warn ? "ai-note warn" : "ai-note muted"}>
        {error ? (
          <>
            <IconAlertCircle /> {error}
          </>
        ) : (
          warn || hint
        )}
      </small>
    </div>
  );
}

/** Each AI plugin's switch (and its own settings) is its `settings.section` row keyed "ai.feature". */
function FeatureCard({ view, rev }: { view: AiView; rev: number }) {
  const t = useT();
  const connected = connectedOf(view);
  const usage = Object.fromEntries(view.usage.last_30_days.map((r) => [r.feature, r.requests]));
  const props = { connected, rev, usage };
  return (
    <div className={connected ? "card ai-step ai-features-card" : "card ai-step ai-features-card is-locked"}>
      <div className="ai-step-head">
        <span className="step-no">2</span>
        <div>
          <h3>{t("aiStepFeatures")}</h3>
          <p className="muted small">{t("aiStepFeaturesHint")}</p>
        </div>
      </div>
      {!connected && <p className="notice">{t("aiConnectFirst")}</p>}
      <div className="ai-fgroup">
        <h4>{t("aiGroupPage")}</h4>
        <Slot name="settings.section" className="ai-features" filter={(c) => c.key === "ai.feature" && c.order < 50} props={props} />
      </div>
      <div className="ai-fgroup">
        <h4>{t("aiGroupReports")}</h4>
        <Slot name="settings.section" className="ai-features" filter={(c) => c.key === "ai.feature" && c.order >= 50} props={props} />
      </div>
      <details className="ai-privacy">
        <summary>
          <IconChevron />
          {t("aiPrivacyTitle")}
        </summary>
        <p className="muted small">{t("aiPrivacy")}</p>
      </details>
    </div>
  );
}

function Usage({ view }: { view: AiView }) {
  const t = useT();
  const rows = view.usage.last_30_days.slice().sort((a, b) => b.requests - a.requests);
  const limit = view.settings.daily_limit;
  const share = usedShare(view.usage.today_requests, limit);
  const most = Math.max(1, ...rows.map((r) => r.requests));
  const total = rows.reduce((n, r) => n + r.requests, 0);
  return (
    <div className="card ai-usage">
      <div className="ai-usage-head">
        <h3>{t("aiUsage")}</h3>
        <span className="muted small">{t("aiUsage30", { n: total.toLocaleString() })}</span>
      </div>
      <div className="ai-today">
        <div className="ai-today-figs">
          <span className="ai-today-n">{view.usage.today_requests}</span>
          <span className="muted small">{limit ? t("aiUsageOfLimit", { limit }) : t("aiUsageNoLimit")}</span>
        </div>
        {limit > 0 && (
          <div className={share >= 0.9 ? "ai-meter high" : share >= 0.7 ? "ai-meter mid" : "ai-meter"} role="meter" aria-valuemin={0} aria-valuemax={limit} aria-valuenow={view.usage.today_requests} aria-label={t("aiUsageToday2")}>
            <span style={{ width: `${share * 100}%` }} />
          </div>
        )}
      </div>
      {rows.length === 0 ? (
        <p className="muted small ai-usage-empty">{t("aiUsageEmpty")}</p>
      ) : (
        <ul className="ai-usage-list">
          {rows.map((r) => (
            <li key={r.feature}>
              <span className="ai-usage-name">{t(`aiF_${r.feature}`)}</span>
              <span className="ai-usage-bar" aria-hidden="true">
                <span style={{ width: `${(r.requests / most) * 100}%` }} />
              </span>
              <span className="ai-usage-n">{t("aiReqN", { n: r.requests })}</span>
              <span className="ai-usage-tok muted">{t("aiTokInOut", { i: r.input_tokens.toLocaleString(), o: r.output_tokens.toLocaleString() })}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
