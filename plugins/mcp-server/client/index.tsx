// Browser part of mcp.server: the MCP connector's card in the AI settings (slot settings.section, key "ai.mcp"):
// turn it on, the address, a token shown once, and how to add it to Claude or Grok.
import { definePlugin, usePlugin, useT } from "@sealpilot/plugin-client";
import { useEffect, useState } from "react";
import { dateTime } from "../../../web/src/format";
import { strings } from "./i18n";
import { AiIcon, ErrorState, Skeleton } from "../../ai-all/client/ui";
import "./mcp.css";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

type McpView = { enabled: boolean; token_set: boolean; token_created_at: number | null; calls_30_days: number; last_used_at: number | null; token?: string };

function McpCard() {
  const t = useT();
  const [v, setV] = useState<McpView | null>(null);
  const [token, setToken] = useState("");
  const [err, setErr] = useState("");
  const [copied, setCopied] = useState("");
  const ctx = usePlugin();
  const call = (method: string, args?: unknown) => ctx.remote.call<McpView>(method, args);
  useEffect(() => {
    call("settings").then(setV, (e) => setErr(errText(e)));
  }, []);
  if (!v)
    return (
      <div className="card mcp">
        {err ? <ErrorState text={err} onRetry={() => call("settings").then(setV, (e) => setErr(errText(e)))} /> : <Skeleton lines={3} />}
      </div>
    );
  const url = `${location.origin}/mcp`;
  const run = async (f: () => Promise<McpView>) => {
    setErr("");
    try {
      const r = await f();
      setV(r);
      if (r.token) setToken(r.token);
    } catch (e) {
      setErr(errText(e));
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
    run(() => call("new_token"));
  };
  return (
    <div className="card mcp">
      <div className="mcp-head">
        <span className="mcp-icon" aria-hidden="true">
          <AiIcon name="plug" size={20} />
        </span>
        <div>
          <h3>{t("mcpTitle")}</h3>
          <p className="muted small">{t("mcpIntro")}</p>
        </div>
      </div>
      <label className="toggle-row mcp-toggle">
        <span>
          <strong>{t("mcpEnable")}</strong>
          <span className="muted small block">{t("mcpPrivacy")}</span>
        </span>
        <input type="checkbox" className="switch" checked={v.enabled} onChange={(e) => run(() => call("set_enabled", { enabled: e.target.checked }))} />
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
              <button type="button" className="link danger" onClick={() => { setToken(""); run(() => call("delete_token")); }}>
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

export default definePlugin({
  id: "mcp.server",
  i18n: strings,
  apply(ctx) {
    ctx.slots.register({ name: "settings.section", key: "ai.mcp", order: 10 }, McpCard);
  },
});
