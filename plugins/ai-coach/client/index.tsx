// Browser part of ai.coach (定制规则): the AI page's tab where the model proposes rule settings from the owner's
// history; only the changes the owner picks and confirms are saved (the plugin's write:rules), and the feature's switch.
import { definePlugin, useHostEnv, useT } from "@sealpilot/plugin-client";
import { useEffect, useState } from "react";
import { AiIcon, api, BusyButton, EmptyState, ErrorState, errorText, FeatureRow, FeatureTab, Spinner, type RowProps } from "../../ai-all/client/kit";
import { deltaOf, undoOf } from "./diff";
import { strings } from "./i18n";
import "./coach.css";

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

function DeltaBadge({ from, to }: { from: unknown; to: unknown }) {
  const t = useT();
  const d = deltaOf(from, to);
  if (d.kind === "up" || d.kind === "down")
    return (
      <span className={`coach-badge ${d.kind}`}>
        {d.kind === "up" ? "↑" : "↓"} {d.pct == null ? t(d.kind === "up" ? "aiCoachRaised" : "aiCoachLowered") : `${Math.abs(d.pct)}%`}
      </span>
    );
  if (d.kind === "on") return <span className="coach-badge on">{t("aiCoachTurnOn")}</span>;
  if (d.kind === "off") return <span className="coach-badge off">{t("aiCoachTurnOff")}</span>;
  if (d.kind === "list")
    return (
      <span className="coach-badge list">
        {d.added.length > 0 && `+${d.added.length}`}
        {d.added.length > 0 && d.removed.length > 0 && " "}
        {d.removed.length > 0 && `−${d.removed.length}`}
      </span>
    );
  return null;
}

function DiffValues({ c }: { c: { from: unknown; to: unknown } }) {
  const t = useT();
  return (
    <span className="coach-diff">
      <span className="from">
        <span className="sr-only">{t("aiCoachNow")} </span>
        {showValue(c.from, t)}
      </span>
      <AiIcon name="arrow" size={14} />
      <span className="to">
        <span className="sr-only">{t("aiCoachNew")} </span>
        {showValue(c.to, t)}
      </span>
    </span>
  );
}

type Stage = "list" | "confirm" | "applied" | "undone";

function RuleCoach() {
  const t = useT();
  const { lang } = useHostEnv();
  const label = useFieldLabel();
  const [p, setP] = useState<Proposal | null>(null);
  const [pick, setPick] = useState<Record<string, boolean>>({});
  const [stage, setStage] = useState<Stage>("list");
  const [applied, setApplied] = useState<CoachChange[]>([]);
  const [undoAsk, setUndoAsk] = useState(false);
  const [busy, setBusy] = useState("");
  const [err, setErr] = useState<{ text: string; retry: () => void } | null>(null);
  const [say, setSay] = useState("");
  const [trial, setTrial] = useState(false);
  useEffect(() => {
    api<{ active: unknown }>("GET", "/trial").then((r) => setTrial(!!r.active), () => {});
  }, []);
  const run = async (instruction = "") => {
    setBusy("suggest");
    setErr(null);
    try {
      const r = await api<Proposal>("POST", "/p/ai.coach/suggest", { lang, instruction, previous: instruction && p ? { summary: p.summary, changes: p.changes } : undefined });
      setP(r);
      setPick(Object.fromEntries(r.changes.map((c) => [c.field, true])));
      setStage("list");
      setSay("");
    } catch (e) {
      setErr({ text: errorText(e), retry: () => run(instruction) });
    } finally {
      setBusy("");
    }
  };
  const chosen = p?.changes.filter((c) => pick[c.field]) ?? [];
  const apply = async () => {
    setBusy("apply");
    setErr(null);
    try {
      // Only the picked changes are sent; the plugin checks them again and saves them through the kernel.
      await api("POST", "/p/ai.coach/apply", { changes: chosen.map((c) => ({ field: c.field, to: c.to })) });
      setApplied(chosen);
      setStage("applied");
    } catch (e) {
      setErr({ text: errorText(e), retry: apply });
    } finally {
      setBusy("");
    }
  };
  const undo = async () => {
    setBusy("undo");
    setErr(null);
    try {
      await api("POST", "/p/ai.coach/apply", { changes: undoOf(applied) });
      setStage("undone");
      setUndoAsk(false);
    } catch (e) {
      setErr({ text: errorText(e), retry: undo });
    } finally {
      setBusy("");
    }
  };
  const reset = () => {
    setP(null);
    setStage("list");
    setApplied([]);
    setErr(null);
  };
  const touchesTrial = trial && chosen.some((c) => TRIAL_FIELDS.includes(c.field));
  const allOn = !!p && p.changes.length > 0 && chosen.length === p.changes.length;
  const errBox = err && <ErrorState compact text={err.text} onRetry={err.retry} />;

  if (stage === "applied" || stage === "undone")
    return (
      <div className="card coach">
        <div className={stage === "applied" ? "coach-done" : "coach-done undone"} role="status">
          <span className="coach-done-icon" aria-hidden="true">
            <AiIcon name={stage === "applied" ? "check" : "undo"} size={22} />
          </span>
          <div>
            <h3>{stage === "applied" ? t("aiCoachApplied", { n: applied.length }) : t("aiCoachUndone", { n: applied.length })}</h3>
            <p className="muted small">{stage === "applied" ? t("aiCoachAppliedHint") : t("aiCoachUndoneHint")}</p>
          </div>
        </div>
        <ul className="coach-applied">
          {applied.map((c) => (
            <li key={c.field}>
              <strong>{label(c.field)}</strong>
              {stage === "applied" ? <DiffValues c={c} /> : <DiffValues c={{ from: c.to, to: c.from }} />}
            </li>
          ))}
        </ul>
        {errBox}
        <div className="coach-actions">
          <a className="coach-link-btn" href="#rules">
            {t("aiCoachSeeRules")}
          </a>
          {stage === "applied" &&
            (undoAsk ? (
              <span className="coach-confirm-inline">
                <span className="small">{t("aiCoachUndoAsk")}</span>
                <BusyButton className="secondary" busy={busy === "undo"} onClick={undo}>
                  {t("aiCoachUndoYes")}
                </BusyButton>
                <button type="button" className="link" onClick={() => setUndoAsk(false)} disabled={!!busy}>
                  {t("aiCoachCancel")}
                </button>
              </span>
            ) : (
              <button type="button" className="secondary coach-undo" onClick={() => setUndoAsk(true)}>
                <AiIcon name="undo" size={15} />
                {t("aiCoachUndo")}
              </button>
            ))}
          <button type="button" className="link" onClick={reset}>
            {t("aiCoachAgain")}
          </button>
        </div>
      </div>
    );

  return (
    <div className="card coach">
      {!p && busy !== "suggest" && (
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
            <BusyButton onClick={() => run()} busy={false}>
              {t("aiCoachStart")}
            </BusyButton>
          </div>
        </div>
      )}
      {busy === "suggest" && (
        <div className="coach-working" aria-live="polite">
          <p className="coach-working-text">
            <Spinner />
            {t("aiCoachWorking")}
          </p>
          <div className="coach-skel">
            {[0, 1, 2].map((i) => (
              <div key={i} className="coach-skel-row">
                <span className="ai-skel-line" style={{ width: 16, height: 16, borderRadius: 4 }} />
                <span className="ai-skel-line" style={{ width: `${[38, 30, 44][i]}%`, height: 12 }} />
                <span className="ai-skel-line" style={{ width: `${[24, 30, 20][i]}%`, height: 12, marginLeft: "auto" }} />
              </div>
            ))}
          </div>
        </div>
      )}
      {p && busy !== "suggest" && (
        <>
          {p.summary && (
            <div className="coach-summary">
              <AiIcon name="sparkle" size={18} />
              <p>{p.summary}</p>
            </div>
          )}
          {p.changes.length === 0 ? (
            <EmptyState icon="check" title={t("aiCoachNoChangeTitle")} text={t("aiCoachNoChange")} />
          ) : stage === "confirm" ? (
            <div className="coach-confirm" role="alertdialog" aria-labelledby="coach-confirm-title">
              <h4 id="coach-confirm-title">{t("aiCoachConfirmTitle", { n: chosen.length })}</h4>
              <ul className="coach-applied">
                {chosen.map((c) => (
                  <li key={c.field}>
                    <strong>{label(c.field)}</strong>
                    <DiffValues c={c} />
                  </li>
                ))}
              </ul>
              {touchesTrial && <p className="warn small">{t("aiCoachTrial")}</p>}
              <p className="muted small">{t("aiCoachConfirmHint")}</p>
              {errBox}
              <div className="coach-actions">
                <BusyButton busy={busy === "apply"} onClick={apply}>
                  {busy === "apply" ? t("aiCoachApplying") : t("aiCoachConfirmYes", { n: chosen.length })}
                </BusyButton>
                <button type="button" className="link" onClick={() => setStage("list")} disabled={!!busy}>
                  {t("aiCoachBack")}
                </button>
              </div>
            </div>
          ) : (
            <>
              <div className="coach-list-head">
                <label className="check">
                  <input
                    type="checkbox"
                    checked={allOn}
                    ref={(el) => {
                      if (el) el.indeterminate = chosen.length > 0 && !allOn;
                    }}
                    onChange={(e) => setPick(Object.fromEntries(p.changes.map((c) => [c.field, e.target.checked])))}
                  />
                  <span>{t("aiCoachPickAll")}</span>
                </label>
                <span className="muted small">{t("aiCoachPicked", { n: chosen.length, m: p.changes.length })}</span>
              </div>
              <ul className="coach-list">
                {p.changes.map((c) => (
                  <li key={c.field} className={pick[c.field] ? "on" : ""}>
                    <label className="coach-row">
                      <input type="checkbox" checked={!!pick[c.field]} onChange={(e) => setPick({ ...pick, [c.field]: e.target.checked })} />
                      <span className="coach-row-main">
                        <span className="coach-row-top">
                          <strong>{label(c.field)}</strong>
                          <DeltaBadge from={c.from} to={c.to} />
                        </span>
                        <DiffValues c={c} />
                        <span className="coach-reason">{c.reason}</span>
                      </span>
                    </label>
                  </li>
                ))}
              </ul>
              {touchesTrial && <p className="warn small">{t("aiCoachTrial")}</p>}
              <p className="muted small">{t("aiCoachBasis", { n: p.trades, m: p.model })}</p>
              {errBox}
              <div className="coach-actions">
                <button onClick={() => setStage("confirm")} disabled={!!busy || chosen.length === 0}>
                  {t("aiCoachApply", { n: chosen.length })}
                </button>
                <button type="button" className="link" onClick={reset} disabled={!!busy}>
                  {t("aiCoachDiscard")}
                </button>
              </div>
            </>
          )}
          {stage === "list" && (
            <form
              className="coach-refine"
              onSubmit={(e) => {
                e.preventDefault();
                if (say.trim()) run(say.trim());
              }}
            >
              <input value={say} onChange={(e) => setSay(e.target.value)} placeholder={t("aiCoachRefine")} maxLength={1000} aria-label={t("aiCoachRefine")} />
              <button className="secondary" disabled={!!busy || !say.trim()}>
                {t("aiCoachRevise")}
              </button>
            </form>
          )}
        </>
      )}
      {!p && err && errBox}
      <p className="muted small coach-note">{t("aiCoachNote")}</p>
    </div>
  );
}

function CoachTab() {
  const t = useT();
  return (
    <FeatureTab off={{ text: t("aiCoachOff"), icon: "coach" }}>
      <RuleCoach />
    </FeatureTab>
  );
}

export default definePlugin({
  id: "ai.coach",
  i18n: strings,
  apply(ctx) {
    ctx.slots.register({ name: "ai.tab", key: "coach", order: 20 }, CoachTab);
    ctx.slots.register<RowProps>({ name: "settings.section", key: "ai.feature", order: 40 }, (p) => <FeatureRow name="rule_coach" {...p} />);
  },
});
