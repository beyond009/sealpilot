// The chat of ai.chat (问答) and ai.mind's calm-down chat: questions in, answers streamed as NDJSON (each lookup
// as it starts, then the answer). Kept in this browser until "new chat".
import { useHostEnv, useT } from "@sealpilot/plugin-client";
import { useEffect, useRef, useState } from "react";
import { api, ApiError, CopyButton, errorText, Markdown } from "./kit";
import "./ai.css";

export type ChatTurn = { role: "user" | "assistant"; content: string };
export type AiAnswer = { text: string; tools_used: string[]; usage: { input: number; output: number }; requests: number; truncated: boolean };
type Lookup = { name: string; args: Record<string, unknown> };

/** Ask with live progress: each lookup is reported as it starts. Falls back to the plain endpoint where there is no stream. */
async function askStream(path: string, body: unknown, signal: AbortSignal, onLookup: (l: Lookup) => void): Promise<AiAnswer> {
  const res = await fetch(`/api${path}/stream`, {
    method: "POST",
    credentials: "same-origin",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
    signal,
  });
  if (res.status === 404 || res.status === 405) return api<AiAnswer>("POST", path, body);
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

/** `path` is the plugin's ask route (/p/<id>/ask); `storageKey` where the conversation is kept. */
export function Chat({ path, storageKey, calm }: { path: string; storageKey: string; calm?: boolean }) {
  const t = useT();
  const { lang } = useHostEnv();
  const [turns, setTurns] = useState<(ChatTurn & { meta?: AiAnswer })[]>(() => {
    try {
      return JSON.parse(localStorage.getItem(storageKey) ?? sessionStorage.getItem(storageKey) ?? "[]");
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
    localStorage.setItem(storageKey, JSON.stringify(turns.slice(-40)));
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
      const a = await askStream(path, { messages: next.map(({ role, content }) => ({ role, content })), lang }, ctl.signal, (l) => setLookups((x) => [...x, l]));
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
  const examples = calm ? [t("mindEx1"), t("mindEx2"), t("mindEx3"), t("mindEx4")] : [t("aiEx1"), t("aiEx2"), t("aiEx3"), t("aiEx4"), t("aiEx5")];
  return (
    <div className={calm ? "card chat calm" : "card chat"}>
      {turns.length === 0 ? (
        <div className="chat-empty">
          <p className="muted">{calm ? t("mindCalmHint") : t("aiAskHint")}</p>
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
          placeholder={calm ? t("mindPlaceholder") : t("aiPlaceholder")}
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
      <p className="muted small">{calm ? t("mindSafety") : t("aiDisclaimer")}</p>
    </div>
  );
}
