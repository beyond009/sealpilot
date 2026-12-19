// The AI page: a shell for the AI plugins. Its tabs come from the `ai.tab` slot (问答 ai.chat, 定制规则 ai.coach,
// 前车之鉴 ai.precedent, 心态 ai.mind, then any other plugin's), and its settings tab holds the model connection
// (the app's, /api/kernel/llm), each feature's switch (`settings.section` contributions keyed "ai.feature"), the
// usage and the MCP connector (key "ai.mcp").
import { Slot, usePluginHost, useSlotList, type Contribution } from "@sealpilot/plugin-client/host";
import { useEffect, useState } from "react";
import { api, errorText, type AiProtocol, type AiSettings, type AiView } from "./api";
import { useT } from "./i18n";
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
  useEffect(() => {
    api<AiView>("GET", "/kernel/llm").then(setView, () => {});
  }, []);
  return [view, setView] as const;
}

/** A tab: a plugin's `ai.tab` contribution as "<plugin>/<key>", or the settings. */
type Tab = string;
const SETTINGS = "settings";
const tabOf = (c: Contribution) => `${c.pluginId}/${c.key}`;
// Tabs other pages ask for by their old names.
const OLD_TABS: Record<string, string> = { ask: "ai.chat/ask", rules: "ai.coach/coach", precedent: "ai.precedent/precedent", mind: "ai.mind/mind" };

export function AiPage() {
  const t = useT();
  const [view, setView] = useAiView();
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
  if (!view || !tab || !loaded) return null;
  const current = tabs.find((c) => tabOf(c) === tab);
  const saved = (v: AiView) => {
    setView(v);
    setRev((n) => n + 1);
  };
  return (
    <section className="ai-page">
      <div className="row-between ai-head">
        <div>
          <h2>{t("aiTitle")}</h2>
          <p className="muted">{t("aiIntro")}</p>
        </div>
        <div className="seg">
          {tabs.map((c) => (
            <button key={c.id} className={current === c ? "on" : ""} onClick={() => setTab(tabOf(c))}>
              {host.slotLabel(c)}
            </button>
          ))}
          <button className={!current ? "on" : ""} onClick={() => setTab(SETTINGS)}>
            {t("aiTabSettings")}
          </button>
        </div>
      </div>
      {current ? (
        <Slot name="ai.tab" filter={(c) => c === current} />
      ) : (
        <>
          <Settings view={view} onSaved={saved} rev={rev} />
          <Slot name="settings.section" filter={(c) => c.key === "ai.mcp"} />
        </>
      )}
    </section>
  );
}

// ---------- settings ----------

/** The model connection is saved together, after a successful test; features save as soon as they are switched. */
function Settings({ view, onSaved, rev }: { view: AiView; onSaved: (v: AiView) => void; rev: number }) {
  return (
    <div className="ai-settings">
      <Connection view={view} onSaved={onSaved} />
      <FeatureCard view={view} rev={rev} />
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
      const r = await api<{ models: string[] }>("POST", "/kernel/llm/models", body());
      setModels(r.models);
      setMsg({ ok: true, text: t("aiModelsFound", { n: r.models.length }) });
    });
  const testAndSave = (e: React.FormEvent) => {
    e.preventDefault();
    act("save", async () => {
      if (removeKey) {
        const v = await api<AiView>("PUT", "/kernel/llm", { settings: { ...merged(), enabled: false }, api_key: "" });
        onSaved(v);
        setRemoveKey(false);
        setMsg({ ok: true, text: t("aiKeyRemoved") });
        return;
      }
      const r = await api<{ reply: string; ms: number }>("POST", "/kernel/llm/test", body());
      const v = await api<AiView>("PUT", "/kernel/llm", body());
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

/** Each AI plugin's switch (and its own settings) is its `settings.section` row keyed "ai.feature". */
function FeatureCard({ view, rev }: { view: AiView; rev: number }) {
  const t = useT();
  const s = view.settings;
  const connected = hasKey(view, s.base_url) && !!s.model;
  return (
    <div className="card ai-step">
      <h3>
        <span className="step-no">2</span>
        {t("aiStepFeatures")}
      </h3>
      <p className="muted small">{t("aiPrivacy")}</p>
      {!connected && <p className="notice">{t("aiConnectFirst")}</p>}
      <Slot name="settings.section" className="ai-features" filter={(c) => c.key === "ai.feature"} props={{ connected, rev }} />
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
