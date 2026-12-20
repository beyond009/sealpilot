// The chat of ai.chat (问答) and ai.mind's calm-down chat: questions in, answers streamed as NDJSON (each lookup
// as it starts, optionally its result count and the answer's text in pieces, then the answer). Kept in this
// browser until "new chat".
//
// Layout: one reading column; the reader's messages as quiet bubbles on the right, the answers as plain text with
// the SealPilot mark; the composer sticks to the bottom of the window. The log follows new text until the reader
// scrolls up, then offers a way back to the latest.
import { useHostEnv, useRemote, useT } from "@sealpilot/plugin-client";
import { useCallback, useEffect, useId, useLayoutEffect, useReducer, useRef, useState, type ReactNode } from "react";
import { applyEvent, charHint, composerKey, distanceFromEnd, MAX_CHARS, NEAR_END, nextFollow, nextReveal, splitLines, type Step, type StreamEvent } from "./chat-logic";
import { chatText } from "./chat-text";
import { api, ApiError, errorText, openAiTab, type Feature } from "./kit";
import { Markdown } from "./md";
import "./ai.css";

export type ChatTurn = { role: "user" | "assistant"; content: string };
export type AiAnswer = { text: string; tools_used: string[]; usage: { input: number; output: number }; requests: number; truncated: boolean };
type Turn = ChatTurn & { meta?: AiAnswer; at?: number; steps?: Step[]; stopped?: boolean };
type Lookup = { name: string; args: Record<string, unknown> };
type Failure = { kind: "error" | "stopped"; msg: string };

/** Ask with live progress. Falls back to the plain endpoint where there is no stream. */
async function askStream(path: string, body: unknown, signal: AbortSignal, on: (ev: StreamEvent) => void): Promise<AiAnswer> {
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
    const split = splitLines(buf + value);
    buf = split.rest;
    for (const line of split.lines) {
      const ev = JSON.parse(line) as StreamEvent;
      if (ev.type === "answer") return ev.answer as AiAnswer;
      if (ev.type === "error") throw new ApiError(502, ev.error);
      on(ev);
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

const reducedMotion = () => typeof window !== "undefined" && !!window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
const scroller = () => document.scrollingElement ?? document.documentElement;
/** The window's scroll, with the chat's own end as "the end" (the calm-down chat has other cards below it). */
const metrics = (chat: HTMLElement | null) => {
  const top = scroller().scrollTop;
  const end = chat ? chat.getBoundingClientRect().bottom + top : scroller().scrollHeight;
  return { top, viewport: window.innerHeight, height: end };
};

// ---------- icons ----------

const Svg = ({ children, size = 16 }: { children: ReactNode; size?: number }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    {children}
  </svg>
);
const IconUp = () => (
  <Svg size={18}>
    <path d="M12 19V5M5 12l7-7 7 7" />
  </Svg>
);
const IconStop = () => (
  <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
    <rect x="2" y="2" width="10" height="10" rx="2" fill="currentColor" />
  </svg>
);
const IconDown = () => (
  <Svg>
    <path d="M12 5v14M5 12l7 7 7-7" />
  </Svg>
);
const IconCopy = () => (
  <Svg size={15}>
    <rect x="9" y="9" width="11" height="11" rx="2" />
    <path d="M5 15V6a2 2 0 0 1 2-2h8" />
  </Svg>
);
const IconCheck = ({ size = 15 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M5 12.5l4.5 4.5L19 7.5" />
  </Svg>
);
const IconRedo = () => (
  <Svg size={15}>
    <path d="M20 11a8 8 0 1 0-2.3 5.7" />
    <path d="M20 4v7h-7" />
  </Svg>
);
const IconPlus = () => (
  <Svg size={15}>
    <path d="M12 5v14M5 12h14" />
  </Svg>
);
const IconChevron = () => (
  <Svg size={14}>
    <path d="M9 6l6 6-6 6" />
  </Svg>
);
const IconAlert = () => (
  <Svg>
    <circle cx="12" cy="12" r="9" />
    <path d="M12 7.5v5.5M12 16.5v.01" />
  </Svg>
);

/** SealPilot's mark in the chat: a sounding, a point and the rings it sends out. They pulse while it works. */
function Mark({ live }: { live?: boolean }) {
  return (
    <span className={live ? "chat-mark live" : "chat-mark"} aria-hidden="true">
      <svg width="16" height="16" viewBox="0 0 16 16" fill="none">
        <circle cx="8" cy="8" r="1.9" fill="currentColor" />
        <path className="ring r1" d="M4.6 4.6a4.8 4.8 0 0 0 0 6.8M11.4 4.6a4.8 4.8 0 0 1 0 6.8" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
        <path className="ring r2" d="M2.3 2.3a8 8 0 0 0 0 11.4M13.7 2.3a8 8 0 0 1 0 11.4" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
      </svg>
    </span>
  );
}

// ---------- parts ----------

function ActionButton({ label, onClick, children, disabled }: { label: string; onClick: () => void; children: ReactNode; disabled?: boolean }) {
  return (
    <button type="button" className="chat-act" aria-label={label} title={label} onClick={onClick} disabled={disabled}>
      {children}
    </button>
  );
}

function CopyAction({ text, tx }: { text: string; tx: ReturnType<typeof chatText> }) {
  const [done, setDone] = useState(false);
  return (
    <ActionButton
      label={done ? tx("copied") : tx("copy")}
      onClick={() =>
        navigator.clipboard?.writeText(text).then(() => {
          setDone(true);
          setTimeout(() => setDone(false), 1500);
        })
      }
    >
      {done ? <IconCheck /> : <IconCopy />}
    </ActionButton>
  );
}

/** The lookups of one answer: open while they run, then folded into one line that opens again on a click. */
function Steps({ steps, running, tx }: { steps: Step[]; running: boolean; tx: ReturnType<typeof chatText> }) {
  const lookupText = useLookupText();
  const [open, setOpen] = useState<boolean | null>(null);
  const id = useId();
  if (steps.length === 0) return null;
  const isOpen = open ?? running;
  const current = steps.find((s) => !s.done);
  const head = running ? (current ? tx("looking", { s: lookupText(current) }) : tx("lookingNow")) : tx("lookedUp", { n: steps.length });
  return (
    <div className={`chat-steps${isOpen ? " open" : ""}${running ? " running" : ""}`}>
      <button type="button" className="chat-steps-head" aria-expanded={isOpen} aria-controls={id} onClick={() => setOpen(!isOpen)}>
        <span className="chat-steps-icon">{running ? <span className="chat-spin" /> : <IconCheck size={14} />}</span>
        <span className={running ? "chat-steps-label shimmer" : "chat-steps-label"}>{head}</span>
        <span className="chat-steps-chev">
          <IconChevron />
        </span>
      </button>
      {isOpen && (
        <ol className="chat-steps-list" id={id}>
          {steps.map((s, i) => (
            <li key={i} className={s.done ? "done" : "run"}>
              <span className="chat-steps-dot" aria-hidden="true">
                {s.done ? <IconCheck size={11} /> : <span className="chat-spin sm" />}
              </span>
              <span className="chat-steps-name">{lookupText(s)}</span>
              {s.count !== undefined && <span className="chat-steps-n">{tx("found", { n: s.count })}</span>}
            </li>
          ))}
        </ol>
      )}
    </div>
  );
}

const timeOf = (at: number | undefined, lang: string) =>
  at ? new Intl.DateTimeFormat(lang === "zh" ? "zh-CN" : "en-GB", { hour: "2-digit", minute: "2-digit", month: "short", day: "numeric" }).format(at) : "";

/** "New chat", with a confirmation in place. */
function NewChat({ onClear, tx }: { onClear: () => void; tx: ReturnType<typeof chatText> }) {
  const [ask, setAsk] = useState(false);
  const yes = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (ask) yes.current?.focus();
  }, [ask]);
  if (!ask)
    return (
      <button type="button" className="chat-new" onClick={() => setAsk(true)}>
        <IconPlus />
        {tx("newChat")}
      </button>
    );
  return (
    <div className="chat-confirm" role="group" aria-label={tx("clearAsk")} onKeyDown={(e) => e.key === "Escape" && setAsk(false)}>
      <span>{tx("clearAsk")}</span>
      <button type="button" className="chat-confirm-yes" ref={yes} onClick={() => (setAsk(false), onClear())}>
        {tx("clear")}
      </button>
      <button type="button" className="chat-confirm-no" onClick={() => setAsk(false)}>
        {tx("cancel")}
      </button>
    </div>
  );
}

// ---------- the chat ----------

/** A run: the answer being received. The text shown catches up with `target` frame by frame. */
type Run = { base: Turn[]; ctl: AbortController; steps: Step[]; target: string; shown: number; answer?: AiAnswer; deltas: boolean };

/** `path` is the plugin's ask route (/p/<id>/ask); `storageKey` where the conversation is kept. */
export function Chat({ path, storageKey, calm }: { path: string; storageKey: string; calm?: boolean }) {
  const t = useT();
  const { lang } = useHostEnv();
  const tx = chatText(lang);
  const feature = useRemote<Feature>("feature");
  const noModel = feature.data ? feature.data.on && !feature.data.ready : false;
  const [turns, setTurns] = useState<Turn[]>(() => {
    try {
      const v = JSON.parse(localStorage.getItem(storageKey) ?? sessionStorage.getItem(storageKey) ?? "[]");
      return Array.isArray(v) ? v : [];
    } catch {
      return [];
    }
  });
  const [input, setInput] = useState("");
  const [failure, setFailure] = useState<Failure | null>(null);
  const [status, setStatus] = useState("");
  const run = useRef<Run | null>(null);
  const [, tick] = useReducer((x: number) => x + 1, 0);
  const busy = run.current !== null;
  const box = useRef<HTMLTextAreaElement>(null);
  const follow = useRef(true);
  const lastTop = useRef(0);
  const [away, setAway] = useState(false);
  const lookupText = useLookupText();
  const root = useRef<HTMLDivElement>(null);

  useEffect(() => {
    // Kept until "new chat", across reloads and closed tabs (this browser only).
    localStorage.setItem(storageKey, JSON.stringify(turns.slice(-40)));
  }, [turns, storageKey]);
  useEffect(() => () => run.current?.ctl.abort(), []);

  // Follow new text while the reader is at the latest.
  useEffect(() => {
    const onScroll = () => {
      const m = metrics(root.current);
      follow.current = nextFollow(lastTop.current, follow.current, m);
      lastTop.current = m.top;
      setAway(!follow.current && distanceFromEnd(m) > NEAR_END);
    };
    lastTop.current = metrics(root.current).top;
    window.addEventListener("scroll", onScroll, { passive: true });
    return () => window.removeEventListener("scroll", onScroll);
  }, []);
  const toEnd = useCallback((smooth: boolean) => {
    const m = metrics(root.current);
    const top = Math.max(0, m.height - m.viewport);
    if (Math.abs(top - m.top) > 1) window.scrollTo({ top, behavior: smooth && !reducedMotion() ? "smooth" : "auto" });
  }, []);
  useLayoutEffect(() => {
    if (follow.current && (turns.length > 0 || busy)) {
      toEnd(false);
      lastTop.current = metrics(root.current).top;
    }
  });

  // The composer grows with its text, up to a limit (then it scrolls).
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, window.innerWidth < 600 ? 168 : 240)}px`;
  }, [input]);

  const commit = (r: Run, text: string, stopped?: boolean) => {
    run.current = null;
    setTurns([...r.base, { role: "assistant", content: text, meta: r.answer, at: Date.now(), steps: r.steps, stopped }]);
    setStatus(tx("done"));
  };

  // Reveal the answer frame by frame; commit it once all of it shows.
  const animate = (r: Run) => {
    let last = performance.now();
    const frame = (now: number) => {
      if (run.current !== r) return;
      if (r.shown < r.target.length) {
        r.shown = reducedMotion() ? r.target.length : nextReveal(r.shown, r.target.length, now - last);
        tick();
      } else if (r.answer) {
        commit(r, r.answer.text || t("aiEmpty"));
        return;
      }
      last = now;
      requestAnimationFrame(frame);
    };
    requestAnimationFrame(frame);
  };

  /** Asks again with `base`, which ends with the reader's question. */
  const ask = async (base: Turn[]) => {
    if (run.current) return;
    const ctl = new AbortController();
    const r: Run = { base, ctl, steps: [], target: "", shown: 0, deltas: false };
    run.current = r;
    setTurns(base);
    setFailure(null);
    setStatus(tx("thinking"));
    follow.current = true;
    animate(r);
    tick();
    try {
      const a = await askStream(path, { messages: base.map(({ role, content }) => ({ role, content })), lang }, ctl.signal, (ev) => {
        if (run.current !== r) return;
        r.steps = applyEvent(r.steps, ev);
        if (ev.type === "tool") setStatus(tx("looking", { s: lookupText({ name: ev.name, args: ev.args ?? {} }) }));
        if (ev.type === "delta") {
          if (!r.deltas) setStatus(tx("answering"));
          r.deltas = true;
          r.target += ev.text;
        }
        tick();
      });
      if (run.current !== r) return;
      r.steps = applyEvent(r.steps, { type: "answer", answer: a });
      r.answer = a;
      // The final text wins over the pieces (it is what is kept); the part already shown stays shown.
      const text = a.text || t("aiEmpty");
      if (!text.startsWith(r.target.slice(0, r.shown))) r.shown = 0;
      r.target = text;
      if (!r.deltas) setStatus(tx("answering"));
      tick();
    } catch (e) {
      if (run.current !== r) return;
      run.current = null;
      if (ctl.signal.aborted) return;
      const msg = errorText(e);
      setFailure({ kind: "error", msg });
      setStatus(`${tx("failed")} ${msg}`);
      // Perhaps the model connection went away: the notice above the composer says so.
      feature.refresh();
      tick();
    }
  };

  const stop = () => {
    const r = run.current;
    if (!r) return;
    r.ctl.abort();
    if (r.shown > 0) commit(r, r.target.slice(0, r.shown), true);
    else {
      run.current = null;
      setFailure({ kind: "stopped", msg: tx("stopped") });
      setStatus(tx("stoppedPartial"));
      tick();
    }
  };

  const send = (q: string) => {
    q = q.trim();
    if (!q || run.current || charHint(q.length).over || noModel) return;
    // A question that failed is replaced by the new one.
    const base = failure && turns.at(-1)?.role === "user" ? turns.slice(0, -1) : turns;
    setInput("");
    void ask([...base, { role: "user", content: q, at: Date.now() }]);
  };
  const retry = () => void ask(turns);
  const regenerate = () => void ask(turns.slice(0, -1));
  const clear = () => {
    run.current?.ctl.abort();
    run.current = null;
    setTurns([]);
    setFailure(null);
    setStatus("");
    box.current?.focus();
  };

  const examples = calm ? [t("mindEx1"), t("mindEx2"), t("mindEx3"), t("mindEx4")] : [t("aiEx1"), t("aiEx2"), t("aiEx3"), t("aiEx4"), t("aiEx5"), t("aiEx6")];
  const r = run.current;
  const empty = turns.length === 0 && !r;
  const hint = charHint(input.length);
  const lastAssistant = !r && !failure && turns.at(-1)?.role === "assistant" ? turns.length - 1 : -1;

  return (
    <div ref={root} className={`chat${calm ? " calm" : ""}${empty ? " is-empty" : ""}`}>
      {!empty && (
        <div className="chat-bar">
          <NewChat onClear={clear} tx={tx} />
        </div>
      )}
      {noModel && (
        <div className="chat-nomodel" role="status">
          <span>
            <strong>{tx("noModel")}</strong> {tx("noModelFix")}
          </span>
          <button type="button" className="chat-pill" onClick={() => openAiTab("settings")}>
            {tx("openSettings")}
          </button>
        </div>
      )}
      {empty ? (
        <div className="chat-welcome">
          <Mark />
          <h3 className="chat-greet">{calm ? tx("greetCalm") : tx("greet")}</h3>
          <p className="chat-sub">{calm ? t("mindCalmHint") : t("aiAskHint")}</p>
          <div className="chat-suggest">
            {examples.map((e) => (
              <button
                key={e}
                type="button"
                className="chat-card"
                disabled={noModel}
                onClick={() => {
                  setInput(e);
                  requestAnimationFrame(() => {
                    const el = box.current;
                    el?.focus();
                    el?.setSelectionRange(e.length, e.length);
                  });
                }}
              >
                {e}
              </button>
            ))}
          </div>
        </div>
      ) : (
        <ol className="chat-log" aria-label={tx("log")}>
          {turns.map((m, i) =>
            m.role === "user" ? (
              <li key={i} className="chat-msg user">
                <span className="sr-only">{tx("you")}: </span>
                <div className="chat-bubble">{m.content}</div>
                <div className="chat-acts">
                  {m.at && <time className="chat-time">{timeOf(m.at, lang)}</time>}
                  <CopyAction text={m.content} tx={tx} />
                </div>
              </li>
            ) : (
              <li key={i} className="chat-msg assistant">
                <Mark />
                <div className="chat-body">
                  <span className="sr-only">{tx("assistant")}: </span>
                  {m.steps && m.steps.length > 0 && <Steps steps={m.steps} running={false} tx={tx} />}
                  <Markdown text={m.content} />
                  {(m.stopped || m.meta?.truncated) && <p className="chat-flag">{m.stopped ? tx("stoppedPartial") : tx("truncated")}</p>}
                  <div className="chat-acts">
                    <CopyAction text={m.content} tx={tx} />
                    {i === lastAssistant && (
                      <ActionButton label={tx("regenerate")} onClick={regenerate} disabled={noModel}>
                        <IconRedo />
                      </ActionButton>
                    )}
                    {m.at && <time className="chat-time">{timeOf(m.at, lang)}</time>}
                  </div>
                </div>
              </li>
            ),
          )}
          {r && (
            <li className="chat-msg assistant live" aria-busy="true">
              <Mark live />
              <div className="chat-body">
                <Steps steps={r.steps} running={r.shown === 0 && !r.answer} tx={tx} />
                {r.shown > 0 ? (
                  <Markdown text={r.target.slice(0, r.shown)} caret />
                ) : r.steps.length === 0 || r.answer ? (
                  <div className="chat-thinking">
                    <span className="shimmer">{tx("thinking")}</span>
                    <span className="chat-skel" />
                    <span className="chat-skel short" />
                  </div>
                ) : null}
              </div>
            </li>
          )}
          {failure && !r && (
            <li className="chat-msg assistant">
              <Mark />
              <div className={`chat-fail ${failure.kind}`} role={failure.kind === "error" ? "alert" : undefined}>
                {failure.kind === "error" && (
                  <span className="chat-fail-icon">
                    <IconAlert />
                  </span>
                )}
                <div className="chat-fail-text">
                  {failure.kind === "error" ? (
                    <>
                      <strong>{tx("failed")}</strong> <span>{failure.msg}</span>
                    </>
                  ) : (
                    <span>{failure.msg}</span>
                  )}
                </div>
                <div className="chat-fail-acts">
                  {noModel ? (
                    <button type="button" className="chat-pill" onClick={() => openAiTab("settings")}>
                      {tx("openSettings")}
                    </button>
                  ) : (
                    <button type="button" className="chat-pill" onClick={retry}>
                      <IconRedo />
                      {tx("retry")}
                    </button>
                  )}
                </div>
              </div>
            </li>
          )}
        </ol>
      )}

      <div className={`chat-dock${away && !empty ? " away" : ""}`}>
        {away && !empty && (
          <button
            type="button"
            className="chat-jump"
            onClick={() => {
              follow.current = true;
              setAway(false);
              toEnd(true);
            }}
          >
            <IconDown />
            {tx("jump")}
          </button>
        )}
        <form
          className={`chat-composer${busy ? " busy" : ""}${noModel ? " off" : ""}`}
          onSubmit={(e) => {
            e.preventDefault();
            send(input);
          }}
        >
          <textarea
            ref={box}
            value={input}
            rows={1}
            disabled={noModel}
            aria-label={calm ? t("mindPlaceholder") : t("aiPlaceholder")}
            placeholder={calm ? t("mindPlaceholder") : t("aiPlaceholder")}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={(e) => {
              const k = composerKey({ key: e.key, shiftKey: e.shiftKey, isComposing: e.nativeEvent.isComposing, keyCode: e.keyCode });
              if (k === "send") {
                e.preventDefault();
                send(input);
              }
            }}
          />
          <div className="chat-composer-foot">
            <span className="chat-keys">{tx("keys")}</span>
            {hint.show && (
              <span className={hint.over ? "chat-count over" : "chat-count"} aria-live="polite">
                {tx("tooLong", { n: input.length.toLocaleString(), max: MAX_CHARS.toLocaleString() })}
              </span>
            )}
            {busy ? (
              <button type="button" className="chat-send stop" aria-label={tx("stop")} title={tx("stop")} onClick={stop}>
                <IconStop />
              </button>
            ) : (
              <button type="submit" className="chat-send" aria-label={tx("send")} title={tx("send")} disabled={!input.trim() || hint.over || noModel}>
                <IconUp />
              </button>
            )}
          </div>
        </form>
        <p className="chat-note">{calm ? t("mindSafety") : t("aiDisclaimer")}</p>
      </div>
      <div className="sr-only" aria-live="polite" aria-atomic="true">
        {status}
      </div>
    </div>
  );
}
