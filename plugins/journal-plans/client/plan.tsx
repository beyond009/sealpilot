// journal.plans's editor (slot live.position): why in, where the stop and the target are, for one open position,
// saved as it is typed. Moved here from the app's LiveJournal.tsx; the look (journal.css, kept by the page) and the
// text are unchanged.
import { useT } from "@sealpilot/plugin-client";
import { useEffect, useState } from "react";
import { type LiveTrip } from "../../../web/src/api";
import { money, price } from "../../../web/src/format";
import { MAX_NOTE_LENGTH, planId, type PositionPlan } from "../../../web/src/journal-core";
import { usePlans } from "./store";

/** A price box: keeps what is typed, hands on a number above zero or null. */
function PriceInput({ value, onChange, placeholder, label }: { value: number | null; onChange: (v: number | null) => void; placeholder: string; label: string }) {
  const [text, setText] = useState(value ? String(value) : "");
  // The plans may arrive after the box was drawn: show the saved price unless the box already reads as it.
  useEffect(() => {
    const typed = Number(text);
    if ((text.trim() && typed > 0 ? typed : null) !== value) setText(value ? String(value) : "");
  }, [value]);
  return (
    <label className="plan-price">
      <span>{label}</span>
      <input
        type="number"
        inputMode="decimal"
        min="0"
        step="any"
        placeholder={placeholder}
        value={text}
        onChange={(e) => {
          setText(e.target.value);
          const v = Number(e.target.value);
          onChange(e.target.value.trim() && v > 0 ? v : null);
        }}
      />
    </label>
  );
}

/** Why in, where the stop and the target are, for one open position; saved as it is typed. */
export function PlanEditor({ pos, maxLoss }: { pos: LiveTrip; maxLoss: number }) {
  const t = useT();
  const journal = usePlans();
  const ref = { account_id: pos.account, base: pos.base, dir: pos.dir, opened_ms: pos.opened_ms, inst: pos.inst };
  const plan = journal.plans.find((p) => p.account_id === ref.account_id && p.base === ref.base && p.dir === ref.dir && p.opened_ms === ref.opened_ms) ?? null;
  const change = (u: (p: PositionPlan) => PositionPlan) => journal.changePlan(ref, u);
  const stop = plan?.stop ?? null;
  const target = plan?.target ?? null;
  const wrong = stop !== null && (pos.dir === "long" ? stop >= pos.entry : stop <= pos.entry);
  const risk = stop !== null && !wrong && pos.entry > 0 ? (pos.notional * Math.abs(pos.entry - stop)) / pos.entry : null;
  const rr = risk !== null && target !== null && stop !== null ? Math.abs(target - pos.entry) / Math.abs(pos.entry - stop) : null;
  const state = journal.saveState[planId(ref)] ?? "idle";
  return (
    <section className="notes plan-editor" onClick={(e) => e.stopPropagation()}>
      <div className="notes-head">
        <h4>{t("planTitle", { base: pos.base })}</h4>
        <span className={`notes-state ${state}`} role="status">
          {state === "saving" ? t("notesSaving") : state === "saved" ? t("notesSaved") : state === "failed" ? t("notesFailed") : ""}
        </span>
      </div>
      <textarea
        aria-label={t("planReason")}
        rows={3}
        maxLength={MAX_NOTE_LENGTH}
        placeholder={t("planReasonPlaceholder")}
        value={plan?.reason ?? ""}
        onChange={(e) => {
          const v = e.target.value;
          change((p) => ({ ...p, reason: v }));
        }}
      />
      <div className="plan-prices">
        <PriceInput label={t("planStop")} placeholder={t("notesStopPlaceholder", { px: price(pos.entry) })} value={stop} onChange={(v) => change((p) => ({ ...p, stop: v }))} />
        <PriceInput label={t("planTarget")} placeholder={t("planTargetPlaceholder")} value={target} onChange={(v) => change((p) => ({ ...p, target: v }))} />
        <span className="stop-result">
          {wrong ? (
            <span className="warn">{t(pos.dir === "long" ? "notesStopWrongLong" : "notesStopWrongShort")}</span>
          ) : risk !== null ? (
            <>
              {t("planRiskAt")} <b className={`fig ${maxLoss > 0 && risk > maxLoss * 1.05 ? "neg" : ""}`}>{money(risk).replace("+", "")}</b>
              {maxLoss > 0 ? <span className="muted"> {t("planRiskCap", { cap: money(maxLoss).replace("+", "") })}</span> : null}
              {rr !== null ? (
                <>
                  {" · "}
                  {t("planRR")} <b className="fig">{rr.toFixed(2)}</b>
                </>
              ) : null}
            </>
          ) : (
            t("planHint")
          )}
        </span>
      </div>
    </section>
  );
}
