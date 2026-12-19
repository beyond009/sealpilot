// The journal on the Live page: a plan for each open position, and the trades closed in the
// last day with their notes, so both are written while they are fresh.
import { Suspense, lazy, useEffect, useState } from "react";
import { api, type LiveTrip, type TripRow } from "./api";
import { dateTime, money, price, tone } from "./format";
import { useT } from "./i18n";
import { MAX_NOTE_LENGTH, isReviewed, noteId, planWritten, type Journal } from "./journal";
import { TradeNotes } from "./TradeNotes";

const TradeChart = lazy(() => import("./TradeChart").then((m) => ({ default: m.TradeChart })));
const DAY_MS = 86_400_000;

/** A price box: keeps what is typed, hands on a number above zero or null. */
function PriceInput({ value, onChange, placeholder, label }: { value: number | null; onChange: (v: number | null) => void; placeholder: string; label: string }) {
  const [text, setText] = useState(value ? String(value) : "");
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
export function PlanEditor({ journal, pos, maxLoss }: { journal: Journal; pos: LiveTrip; maxLoss: number }) {
  const t = useT();
  const ref = { account_id: pos.account, base: pos.base, dir: pos.dir, opened_ms: pos.opened_ms, inst: pos.inst };
  const plan = journal.plans.find((p) => p.account_id === ref.account_id && p.base === ref.base && p.dir === ref.dir && p.opened_ms === ref.opened_ms) ?? null;
  const change = (u: Parameters<Journal["changePlan"]>[1]) => journal.changePlan(ref, u);
  const stop = plan?.stop ?? null;
  const target = plan?.target ?? null;
  const wrong = stop !== null && (pos.dir === "long" ? stop >= pos.entry : stop <= pos.entry);
  const risk = stop !== null && !wrong && pos.entry > 0 ? (pos.notional * Math.abs(pos.entry - stop)) / pos.entry : null;
  const rr = risk !== null && target !== null && stop !== null ? Math.abs(target - pos.entry) / Math.abs(pos.entry - stop) : null;
  const state = journal.saveState[`plan:${ref.account_id}:${ref.base}:${ref.dir}:${ref.opened_ms}`] ?? "idle";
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

/** Trades closed in the last 24 hours, with a mark for the ones still without notes; each opens to its notes. */
export function RecentCloses({ journal, label }: { journal: Journal; label: (id: number) => string }) {
  const t = useT();
  const [rows, setRows] = useState<TripRow[]>([]);
  const [open, setOpen] = useState<string | null>(null);
  useEffect(() => {
    const load = () =>
      api<TripRow[]>("GET", `/trips?tz=${-new Date().getTimezoneOffset()}&from=${Date.now() - DAY_MS}`).then(setRows, () => {});
    load();
    // A closed trade shows up after the sync that follows its close.
    const id = setInterval(load, 60_000);
    return () => clearInterval(id);
  }, []);
  if (rows.length === 0) return null;
  const waiting = rows.filter((r) => !isReviewed(journal.notes.get(noteId(r.account_id, r.key)))).length;
  return (
    <div className="log-sec">
      <h2>{t("recentClosesTitle")}</h2>
      <p className="muted small">{waiting > 0 ? t("recentClosesWaiting", { n: waiting }) : t("recentClosesDone")}</p>
      <ul className="recent-closes">
        {rows.map((r) => {
          const id = noteId(r.account_id, r.key);
          const done = isReviewed(journal.notes.get(id));
          const planned = planWritten(journal.planOf(r));
          return (
            <li key={id}>
              <button type="button" className="recent-row" aria-expanded={open === id} onClick={() => setOpen(open === id ? null : id)}>
                <span className={`dot ${done ? "done" : ""}`} aria-hidden="true" />
                <span className="strong">{r.base}</span>
                <span className={`dir-pill dir-${r.dir}`}>{t(r.dir)}</span>
                <span className="muted small">{label(r.account_id)}</span>
                <span className="muted small">{dateTime(r.closed_ms).slice(5, 16)}</span>
                {planned ? <span className="muted small">{t("recentHadPlan")}</span> : null}
                <span className={`r-net ${tone(r.net)}`}>{money(r.net)}</span>
                <span className="link-text">{done ? t("recentEdit") : t("recentWrite")}</span>
              </button>
              {open === id && (
                <div className="recent-detail">
                  <Suspense fallback={<p className="muted small">…</p>}>
                    <TradeChart trip={r} />
                  </Suspense>
                  <TradeNotes journal={journal} trip={r} />
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
