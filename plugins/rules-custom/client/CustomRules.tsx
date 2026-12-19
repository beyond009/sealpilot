import { useCallback, useEffect, useRef, useState } from "react";
import { api, errorText } from "../../../web/src/api";
import { dateTime } from "../../../web/src/format";
import { useHostEnv } from "@sealpilot/plugin-client";
import { SkeletonText } from "@sealpilot/ui";

/** rules.custom's own routes (the app's old /api/custom-rules paths forward to them). */
export const BASE = "/p/rules.custom";

type Rule = {
  id: number;
  name: string;
  source: string;
  enabled: boolean;
  last_error: string | null;
  last_run_at: number | null;
  failures: number;
  updated_at: number;
};

type Hit = { ts: number; text: string; key: string };

type TestResult = {
  name: string;
  description: string;
  now: Hit[];
  now_logs: string[];
  now_error: string | null;
  days: number;
  runs: number;
  trades: number;
  total_alerts: number;
  alerts: Hit[];
  logs: string[];
  error: { ts: number; message: string } | null;
  stopped_early: boolean;
  ms: number;
};

const TEXT = {
  en: {
    title: "Custom rules",
    intro: "Rules you write yourself, in JavaScript: with any AI, your own local one included. They run beside the built-in rules on every check and can only read and alert.",
    step1: "Copy the rule specification and give it to any AI.",
    step2: "Describe the rule you want, with numbers. Paste the code it writes below.",
    step3: "Test it on your history, adjust, then save and turn it on.",
    copySpec: "Copy specification",
    copied: "Copied. Paste it into your AI, then describe your rule.",
    download: "Download as file",
    none: "No custom rules yet.",
    lastRun: "last run",
    neverRun: "not run yet",
    failedRuns: "{n} failed runs",
    turnedOff: "turned off after repeated errors",
    edit: "Edit",
    remove: "Delete",
    confirmRemove: "Delete this rule?",
    newRule: "New rule",
    editing: "Edit: {name}",
    loadFile: "Open .js file",
    example: "Start from an example",
    placeholder: "Paste the rule here: export default { name: \"…\", check(ctx) { … } }",
    testOver: "Test over",
    days: "{n} days",
    test: "Test",
    testing: "Testing…",
    save: "Save",
    saveOn: "Save and turn on",
    cancel: "Cancel",
    saved: "Saved.",
    summary: "Past {d} days: {t} trades, {r} runs, {a} alerts, {s} s",
    stoppedEarly: "Stopped early (time limit): the oldest part was not replayed.",
    errorAt: "Error at {at}",
    nowNone: "Right now: no alert.",
    nowSome: "Right now it would alert:",
    nowError: "Right now: error",
    replayNone: "It would not have alerted in this period.",
    showing: "Showing the first {n}.",
    logs: "Log output",
    enabled: "On",
    resetState: "Forget memory",
    stateReset: "The rule's memory (ctx.state) was cleared.",
  },
  zh: {
    title: "自定义规则",
    intro: "用 JavaScript 自己写的规则，可以让任何 AI 来写，包括你本地的 AI。每次检查时和内置规则一起运行，只能读数据、发提醒。",
    step1: "复制规则说明，交给任意一个 AI。",
    step2: "描述你想要的规则，最好带上具体数字。把 AI 写好的代码粘贴到下面。",
    step3: "先用你的历史交易测试、调整，再保存并启用。",
    copySpec: "复制规则说明",
    copied: "已复制。粘贴给你的 AI，再描述你想要的规则。",
    download: "下载为文件",
    none: "还没有自定义规则。",
    lastRun: "上次运行",
    neverRun: "还没运行过",
    failedRuns: "连续 {n} 次出错",
    turnedOff: "多次出错，已自动停用",
    edit: "编辑",
    remove: "删除",
    confirmRemove: "删除这条规则？",
    newRule: "新规则",
    editing: "编辑：{name}",
    loadFile: "打开 .js 文件",
    example: "从示例开始",
    placeholder: "把规则粘贴到这里：export default { name: \"…\", check(ctx) { … } }",
    testOver: "回测范围",
    days: "{n} 天",
    test: "测试",
    testing: "测试中…",
    save: "保存",
    saveOn: "保存并启用",
    cancel: "取消",
    saved: "已保存。",
    summary: "过去 {d} 天：{t} 笔交易，运行 {r} 次，提醒 {a} 次，用时 {s} 秒",
    stoppedEarly: "超出时间限制，提前结束：最早的一段没有回放。",
    errorAt: "{at} 出错",
    nowNone: "现在：不会提醒。",
    nowSome: "现在会提醒：",
    nowError: "现在：出错",
    replayNone: "这段时间内不会有任何提醒。",
    showing: "只显示前 {n} 条。",
    logs: "日志输出",
    enabled: "启用",
    resetState: "清空记忆",
    stateReset: "已清空这条规则的记忆（ctx.state）。",
  },
};

const EXAMPLE = `export default {
  name: "Losing streak cool-down",
  description: "A new position within 2 hours after 3 losing trades in a row.",
  check(ctx) {
    const last = ctx.trades.slice(-3);
    if (last.length < 3 || !last.every((t) => t.net < 0)) return;
    const after = last[2].closedAt;
    for (const p of ctx.positions) {
      if (p.openedAt > after && p.openedAt - after < 2 * 3600e3) {
        const mins = Math.round((p.openedAt - after) / 60000);
        ctx.alert(
          ctx.lang === "zh"
            ? \`连亏 3 笔后 \${mins} 分钟又开了 \${p.base} \${p.side === "long" ? "多" : "空"}\`
            : \`\${p.base} \${p.side} opened \${mins} min after 3 losses in a row\`,
          { key: \`streak:\${p.account}:\${p.symbol}:\${p.openedAt}\` },
        );
      }
    }
  },
};
`;

const PROMPT = {
  en: "\n\n---\nWrite one SealPilot custom rule file that follows the specification above exactly. Write the alert text in English. Use stable alert keys so each situation alerts once, and handle null fields during replays. Reply with only the JavaScript file.\nThe rule: ",
  zh: "\n\n---\n请严格按照上面的规范，写一个 SealPilot 自定义规则文件。提醒文字用中文。用稳定的 alert key，让同一种情况只提醒一次；回放时字段可能是 null，要处理。只回复 JavaScript 文件本身。\n我想要的规则：",
};

export function CustomRules() {
  const lang = (useHostEnv().lang as "en" | "zh");
  const T = TEXT[lang];
  const f = (s: string, v: Record<string, string | number>) => Object.entries(v).reduce((a, [k, x]) => a.split(`{${k}}`).join(String(x)), s);
  const [rules, setRules] = useState<Rule[]>([]);
  const [editing, setEditing] = useState<Rule | null>(null);
  const [source, setSource] = useState("");
  const [days, setDays] = useState(90);
  const [result, setResult] = useState<TestResult | null>(null);
  const [busy, setBusy] = useState<"" | "test" | "save">("");
  const [err, setErr] = useState("");
  const [note, setNote] = useState("");
  const [copied, setCopied] = useState(false);
  const editor = useRef<HTMLDivElement>(null);

  const [loaded, setLoaded] = useState(false);
  const load = useCallback(() => api<Rule[]>("GET", `${BASE}/rules`).then(setRules, (e) => setErr(errorText(e))).finally(() => setLoaded(true)), []);
  useEffect(() => void load(), [load]);

  const spec = async () => {
    const r = await fetch(`/api${BASE}/spec`, { credentials: "same-origin" });
    if (!r.ok) throw new Error(`HTTP ${r.status}`);
    return r.text();
  };
  const copySpec = async () => {
    setErr("");
    try {
      await navigator.clipboard.writeText((await spec()) + PROMPT[lang]);
      setCopied(true);
      setTimeout(() => setCopied(false), 6000);
    } catch (e) {
      setErr(errorText(e));
    }
  };
  const download = async () => {
    try {
      const url = URL.createObjectURL(new Blob([await spec()], { type: "text/markdown" }));
      const a = document.createElement("a");
      a.href = url;
      a.download = "sealpilot-custom-rules.md";
      a.click();
      URL.revokeObjectURL(url);
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const open = (r: Rule | null, src: string) => {
    setEditing(r);
    setSource(src);
    setResult(null);
    setErr("");
    setNote("");
    setTimeout(() => editor.current?.scrollIntoView({ behavior: "smooth", block: "start" }), 0);
  };
  const reset = () => {
    setEditing(null);
    setSource("");
    setResult(null);
    setErr("");
  };
  const readFile = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = "";
    if (file) file.text().then((s) => open(editing, s));
  };

  const test = async () => {
    setBusy("test");
    setErr("");
    setNote("");
    setResult(null);
    try {
      setResult(await api<TestResult>("POST", `${BASE}/test`, { source, days }));
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy("");
    }
  };
  const save = async (enable: boolean) => {
    setBusy("save");
    setErr("");
    try {
      const r = editing
        ? await api<Rule>("PUT", `${BASE}/rules/${editing.id}`, { source, ...(enable ? { enabled: true } : {}) })
        : await api<Rule>("POST", `${BASE}/rules`, { source, enabled: enable });
      setEditing(r);
      setNote(T.saved);
      await load();
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy("");
    }
  };
  const toggle = async (r: Rule, on: boolean) => {
    try {
      await api("PUT", `${BASE}/rules/${r.id}`, { enabled: on });
    } catch (e) {
      setErr(errorText(e));
    }
    load();
  };
  const remove = async (r: Rule) => {
    if (!confirm(T.confirmRemove)) return;
    await api("DELETE", `${BASE}/rules/${r.id}`).catch((e) => setErr(errorText(e)));
    if (editing?.id === r.id) reset();
    load();
  };
  const resetState = async (r: Rule) => {
    await api("PUT", `${BASE}/rules/${r.id}`, { reset_state: true }).then(
      () => setNote(T.stateReset),
      (e) => setErr(errorText(e)),
    );
  };

  const showEditor = editing !== null || source !== "";

  return (
    <div className="cr">
      <div className="cr-head">
        <h3>{T.title}</h3>
        <p className="muted">{T.intro}</p>
      </div>

      <div className="card">
        <ol className="cr-steps">
          <li>
            <span>{T.step1}</span>
            <span className="cr-actions">
              <button type="button" onClick={copySpec}>
                {T.copySpec}
              </button>
              <button type="button" className="secondary" onClick={download}>
                {T.download}
              </button>
            </span>
            {copied && <span className="ok small">{T.copied}</span>}
          </li>
          <li>{T.step2}</li>
          <li>{T.step3}</li>
        </ol>
      </div>

      <div className="card cr-list">
        {!loaded ? (
          <SkeletonText lines={3} widths={["58%", "84%", "40%"]} />
        ) : rules.length === 0 ? (
          <p className="muted">{T.none}</p>
        ) : (
          rules.map((r) => (
            <div key={r.id} className={"cr-rule" + (editing?.id === r.id ? " active" : "")}>
              <div className="cr-rule-main">
                <strong>{r.name}</strong>
                <span className="muted small">
                  {r.last_run_at ? `${T.lastRun} ${dateTime(r.last_run_at)}` : T.neverRun}
                  {r.failures > 0 && <span className="chip warn">{f(T.failedRuns, { n: r.failures })}</span>}
                  {!r.enabled && r.failures >= 10 && <span className="chip warn">{T.turnedOff}</span>}
                </span>
                {r.last_error && <code className="cr-err">{r.last_error}</code>}
              </div>
              <span className="cr-actions">
                <button type="button" className="link" onClick={() => open(r, r.source)}>
                  {T.edit}
                </button>
                <button type="button" className="link danger" onClick={() => remove(r)}>
                  {T.remove}
                </button>
                <input type="checkbox" className="switch" aria-label={T.enabled} checked={r.enabled} onChange={(e) => toggle(r, e.target.checked)} />
              </span>
            </div>
          ))
        )}
        {!showEditor && (
          <div className="cr-actions">
            <button type="button" className="secondary" onClick={() => open(null, EXAMPLE)}>
              {T.example}
            </button>
            <label className="cr-file secondary">
              {T.loadFile}
              <input type="file" accept=".js,.mjs,.txt,text/javascript" onChange={readFile} hidden />
            </label>
            <button type="button" className="secondary" onClick={() => open(null, " ")}>
              {T.newRule}
            </button>
          </div>
        )}
      </div>

      {showEditor && (
        <div className="card" ref={editor}>
          <div className="card-head">
            <h3>{editing ? f(T.editing, { name: editing.name }) : T.newRule}</h3>
            <span className="cr-actions">
              {editing && (
                <button type="button" className="link" onClick={() => resetState(editing)}>
                  {T.resetState}
                </button>
              )}
              <label className="cr-file link">
                {T.loadFile}
                <input type="file" accept=".js,.mjs,.txt,text/javascript" onChange={readFile} hidden />
              </label>
            </span>
          </div>
          <textarea
            className="cr-code"
            value={source}
            onChange={(e) => setSource(e.target.value)}
            placeholder={T.placeholder}
            spellCheck={false}
            autoCapitalize="off"
            autoCorrect="off"
            rows={Math.min(28, Math.max(12, source.split("\n").length + 1))}
          />
          <div className="cr-bar">
            <label className="inline">
              {T.testOver}
              <select value={days} onChange={(e) => setDays(Number(e.target.value))}>
                {[7, 30, 90, 180, 365].map((d) => (
                  <option key={d} value={d}>
                    {f(T.days, { n: d })}
                  </option>
                ))}
              </select>
            </label>
            <button type="button" className="secondary" onClick={test} disabled={!source.trim() || busy !== ""}>
              {busy === "test" ? T.testing : T.test}
            </button>
            <span className="cr-grow" />
            <button type="button" className="link" onClick={reset}>
              {T.cancel}
            </button>
            <button type="button" className="secondary" onClick={() => save(false)} disabled={!source.trim() || busy !== ""}>
              {T.save}
            </button>
            {!editing?.enabled && (
              <button type="button" onClick={() => save(true)} disabled={!source.trim() || busy !== ""}>
                {T.saveOn}
              </button>
            )}
          </div>
          {err && <pre className="cr-error">{err}</pre>}
          {note && <span className="ok small">{note}</span>}
          {result && <Result r={result} T={T} f={f} />}
        </div>
      )}
      {!showEditor && err && <pre className="cr-error">{err}</pre>}
    </div>
  );
}

function Result({ r, T, f }: { r: TestResult; T: (typeof TEXT)["en"]; f: (s: string, v: Record<string, string | number>) => string }) {
  return (
    <div className="cr-result">
      {r.name && (
        <p>
          <strong>{r.name}</strong>
          {r.description && <span className="muted"> · {r.description}</span>}
        </p>
      )}
      {r.now_error ? (
        <pre className="cr-error">
          {T.nowError}: {r.now_error}
        </pre>
      ) : r.now.length === 0 ? (
        <p className="muted">{T.nowNone}</p>
      ) : (
        <>
          <p>{T.nowSome}</p>
          <ul className="cr-hits">
            {r.now.map((h, i) => (
              <li key={i}>{h.text}</li>
            ))}
          </ul>
        </>
      )}
      <p className="cr-summary">
        {f(T.summary, { d: r.days, t: r.trades, r: r.runs, a: r.total_alerts, s: (r.ms / 1000).toFixed(1) })}
      </p>
      {r.stopped_early && <p className="muted small">{T.stoppedEarly}</p>}
      {r.error && (
        <pre className="cr-error">
          {f(T.errorAt, { at: dateTime(r.error.ts) })}: {r.error.message}
        </pre>
      )}
      {r.total_alerts === 0 && !r.error ? (
        <p className="muted">{T.replayNone}</p>
      ) : (
        <ul className="cr-hits">
          {r.alerts.map((h, i) => (
            <li key={i}>
              <time>{dateTime(h.ts)}</time>
              <span>{h.text}</span>
            </li>
          ))}
        </ul>
      )}
      {r.alerts.length < r.total_alerts && <p className="muted small">{f(T.showing, { n: r.alerts.length })}</p>}
      {(r.logs.length > 0 || r.now_logs.length > 0) && (
        <details>
          <summary className="muted small">{T.logs}</summary>
          <pre className="report cr-logs">{[...r.now_logs, ...r.logs].join("\n")}</pre>
        </details>
      )}
    </div>
  );
}
