// Browser part of ai.coach (定制规则): the AI page's tab where the model proposes rule settings from the owner's
// history; only the changes the owner picks and confirms are saved (the plugin's write:rules), and the feature's switch.
import { definePlugin, useHostEnv, useT } from "@sealpilot/plugin-client";
import { useEffect, useState } from "react";
import { api, errorText, FeatureRow, FeatureTab, type RowProps } from "../../ai-all/client/kit";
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

function RuleCoach() {
  const t = useT();
  const { lang } = useHostEnv();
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
      const r = await api<Proposal>("POST", "/p/ai.coach/suggest", { lang, instruction, previous: instruction && p ? { summary: p.summary, changes: p.changes } : undefined });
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
      // Only the picked changes are sent; the plugin checks them again and saves them through the kernel.
      await api("POST", "/p/ai.coach/apply", { changes: chosen.map((c) => ({ field: c.field, to: c.to })) });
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

function CoachTab() {
  const t = useT();
  return (
    <FeatureTab off={{ text: t("aiCoachOff") }}>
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
