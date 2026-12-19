import { useMemo, useState } from "react";
import { errorText, type TripRow } from "./api";
import { money, price, tone } from "./format";
import { useT } from "./i18n";
import { MAX_NOTE_LENGTH, MAX_TAG_LENGTH, MAX_TAGS_PER_TRADE, PRESET_TAGS, formatR, isPreset, noteId, riskOf, type Journal, type PositionPlan } from "./journal";
import "./journal.css";

export function useTagLabel() {
  const t = useT();
  return (tag: string) => (isPreset(tag) ? t(`tag_${tag}`) : tag);
}

/** The writing part of an open trade: followed the plan or not, tags, and a free note. */
export function TradeNotes({ journal, trip }: { journal: Journal; trip: TripRow }) {
  const account = trip.account_id;
  const tradeKey = trip.key;
  const t = useT();
  const label = useTagLabel();
  const id = noteId(account, tradeKey);
  const note = journal.notes.get(id) ?? { account_id: account, key: tradeKey, note: "", tags: [], plan: null, stop: null };
  // The box keeps what is typed; the note gets a stop only when it reads as a price above zero.
  const [stopText, setStopText] = useState(note.stop ? String(note.stop) : "");
  const plan = journal.planOf(trip);
  // Without a stop in the note: the plan's, else the first the monitor saw.
  const fallback = plan?.stop ?? journal.observedOf(trip);
  const fallbackSource = plan?.stop ? "notesStopFromPlan" : "notesStopMonitor";
  const planned = note.stop ?? fallback;
  const risk = riskOf(trip, planned);
  const state = journal.saveState[id] ?? "idle";
  const [text, setText] = useState("");
  const [managing, setManaging] = useState(false);
  const change = (u: Parameters<Journal["change"]>[2]) => journal.change(account, tradeKey, u);
  const toggle = (tag: string) =>
    change((n) => ({ ...n, tags: n.tags.includes(tag) ? n.tags.filter((x) => x !== tag) : n.tags.length < MAX_TAGS_PER_TRADE ? [...n.tags, tag] : n.tags }));
  const setPlan = (v: boolean) => change((n) => ({ ...n, plan: n.plan === v ? null : v }));
  const add = () => {
    const tag = journal.addTag(text);
    setText("");
    if (tag && !note.tags.includes(tag)) toggle(tag);
  };
  return (
    <section className="notes" aria-labelledby={`notes-${id}`} onClick={(e) => e.stopPropagation()}>
      <div className="notes-head">
        <h4 id={`notes-${id}`}>{t("notesTitle")}</h4>
        <span className={`notes-state ${state}`} role="status">
          {state === "saving" ? t("notesSaving") : state === "saved" ? t("notesSaved") : state === "failed" ? t("notesFailed") : ""}
        </span>
      </div>
      {plan && <PlanRecap plan={plan} entry={trip.entry_px} exit={trip.exit_px} />}
      <div className="plan-choice" role="group" aria-label={t("notesPlanQ")}>
        <span>{t("notesPlanQ")}</span>
        <button type="button" aria-pressed={note.plan === true} onClick={() => setPlan(true)}>
          {t("notesPlanYes")}
        </button>
        <button type="button" aria-pressed={note.plan === false} onClick={() => setPlan(false)}>
          {t("notesPlanNo")}
        </button>
      </div>
      <div className="note-tags">
        {journal.offered(note.tags).map((tag) => (
          <button key={tag} type="button" aria-pressed={note.tags.includes(tag)} onClick={() => toggle(tag)}>
            #{label(tag)}
          </button>
        ))}
        <form
          className="add-tag"
          onSubmit={(e) => {
            e.preventDefault();
            add();
          }}
        >
          <input value={text} maxLength={MAX_TAG_LENGTH} placeholder={t("notesNewTag")} aria-label={t("notesNewTag")} onChange={(e) => setText(e.target.value)} />
        </form>
        <button type="button" className="link manage-tags" aria-expanded={managing} onClick={() => setManaging(!managing)}>
          {t("notesManageTags")}
        </button>
      </div>
      {managing && <TagManager journal={journal} />}
      <div className="stop-field">
        <label className="stop-label">
          <span>{t("notesStop")}</span>
          <input
            type="number"
            inputMode="decimal"
            min="0"
            step="any"
            placeholder={fallback ? price(fallback, 6) : t("notesStopPlaceholder", { px: price(trip.entry_px) })}
            value={stopText}
            onChange={(e) => {
              const raw = e.target.value;
              setStopText(raw);
              const v = Number(raw);
              change((n) => ({ ...n, stop: raw.trim() && v > 0 ? v : null }));
            }}
          />
        </label>
        <span className="stop-result">
          {!risk ? (
            t("notesStopHint")
          ) : risk.wrongSide ? (
            <span className="warn">{t(trip.dir === "long" ? "notesStopWrongLong" : "notesStopWrongShort")}</span>
          ) : (
            <>
              {!note.stop && fallback ? `${t(fallbackSource)} ` : ""}
              {t("notesStopRisk", { risk: money(risk.risk).replace("+", "") })} <b className="fig">{risk.r === null ? "—" : formatR(risk.r)}</b>
            </>
          )}
        </span>
      </div>
      <textarea
        aria-label={t("notesTitle")}
        value={note.note}
        maxLength={MAX_NOTE_LENGTH}
        rows={4}
        placeholder={t("notesPlaceholder")}
        onChange={(e) => {
          const v = e.target.value;
          change((n) => ({ ...n, note: v }));
        }}
      />
    </section>
  );
}

/** Show or hide preset tags; rename or remove the user's own (a removed tag stays on its trades). */
function TagManager({ journal }: { journal: Journal }) {
  const t = useT();
  const [editing, setEditing] = useState<{ from: string; to: string } | null>(null);
  const [err, setErr] = useState("");
  const rename = async () => {
    if (!editing) return;
    setErr("");
    try {
      if (editing.to.trim() && editing.to.trim() !== editing.from) await journal.renameTag(editing.from, editing.to);
      setEditing(null);
    } catch (e) {
      setErr(errorText(e));
    }
  };
  return (
    <div className="tag-manager">
      <p className="muted small">{t("notesPresetHint")}</p>
      <div className="note-tags">
        {PRESET_TAGS.map((p) => {
          const hidden = journal.tagSettings.hidden_presets.includes(p);
          return (
            <button key={p} type="button" className={hidden ? "off" : ""} aria-pressed={!hidden} onClick={() => journal.setPresetHidden(p, !hidden)}>
              #{t(`tag_${p}`)}
            </button>
          );
        })}
      </div>
      {journal.tagSettings.tags.length > 0 && (
        <>
          <p className="muted small">{t("notesOwnTags")}</p>
          <ul className="own-tags">
            {journal.tagSettings.tags.map((tag) => (
              <li key={tag}>
                {editing?.from === tag ? (
                  <form
                    onSubmit={(e) => {
                      e.preventDefault();
                      void rename();
                    }}
                  >
                    <input autoFocus value={editing.to} maxLength={MAX_TAG_LENGTH} onChange={(e) => setEditing({ from: tag, to: e.target.value })} />
                    <button type="submit" className="link">
                      {t("notesRenameSave")}
                    </button>
                    <button type="button" className="link" onClick={() => setEditing(null)}>
                      {t("cancel")}
                    </button>
                  </form>
                ) : (
                  <>
                    <span>#{tag}</span>
                    <button type="button" className="link" onClick={() => setEditing({ from: tag, to: tag })}>
                      {t("notesRename")}
                    </button>
                    <button type="button" className="link" onClick={() => journal.removeTag(tag)}>
                      {t("notesRemoveTag")}
                    </button>
                  </>
                )}
              </li>
            ))}
          </ul>
          <p className="muted small">{t("notesRemoveHint")}</p>
        </>
      )}
      {err && <p className="error">{err}</p>}
    </div>
  );
}

/** Per tag, over the trades in view: how many, what they made, how often they won, and R where a stop is known. */
export function TagStats({ journal, rows }: { journal: Journal; rows: TripRow[] }) {
  const t = useT();
  const label = useTagLabel();
  const stats = useMemo(() => {
    const by = new Map<string, { n: number; net: number; wins: number; rs: number[] }>();
    for (const r of rows) {
      const n = journal.notes.get(noteId(r.account_id, r.key));
      if (!n || n.tags.length === 0) continue;
      const x = riskOf(r, journal.stopOf(r)?.px)?.r;
      for (const tag of n.tags) {
        const s = by.get(tag) ?? { n: 0, net: 0, wins: 0, rs: [] };
        s.n += 1;
        s.net += r.net;
        if (r.net > 0) s.wins += 1;
        if (x != null) s.rs.push(x);
        by.set(tag, s);
      }
    }
    // Costliest first: that is where a rule or a habit pays most.
    return [...by.entries()].sort((a, b) => a[1].net - b[1].net);
  }, [rows, journal]);
  if (stats.length === 0) return null;
  return (
    <details className="tag-stats">
      <summary>{t("tagStatsTitle", { n: stats.length })}</summary>
      <table>
        <thead>
          <tr>
            <th>{t("tagStatsTag")}</th>
            <th className="r">{t("tagStatsTrades")}</th>
            <th className="r">{t("net")}</th>
            <th className="r">{t("tagStatsWin")}</th>
            <th className="r">{t("tagStatsAvgR")}</th>
          </tr>
        </thead>
        <tbody>
          {stats.map(([tag, s]) => (
            <tr key={tag}>
              <td>#{label(tag)}</td>
              <td className="r">{s.n}</td>
              <td className={`r ${tone(s.net)}`}>{money(s.net)}</td>
              <td className="r">{Math.round((s.wins / s.n) * 100)}%</td>
              <td className="r" title={s.rs.length ? t("tagStatsRCount", { n: s.rs.length }) : undefined}>
                {s.rs.length ? formatR(s.rs.reduce((a, b) => a + b, 0) / s.rs.length) : "—"}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </details>
  );
}

/** The plan written while the trade was open, read back next to what happened. */
function PlanRecap({ plan, entry, exit }: { plan: PositionPlan; entry: number; exit: number }) {
  const t = useT();
  const rr = plan.stop && plan.target && Math.abs(entry - plan.stop) > 0 ? Math.abs(plan.target - entry) / Math.abs(entry - plan.stop) : null;
  return (
    <div className="plan-recap">
      <h5>{t("planRecapTitle")}</h5>
      {plan.reason.trim() ? <p className="plan-reason">{plan.reason}</p> : null}
      <p className="plan-figures">
        {plan.stop ? <span>{t("planStop")} <b>{price(plan.stop, 6)}</b></span> : null}
        {plan.target ? <span>{t("planTarget")} <b>{price(plan.target, 6)}</b></span> : null}
        {rr !== null ? <span>{t("planRR")} <b>{rr.toFixed(2)}</b></span> : null}
        <span>{t("planActualExit")} <b>{price(exit, 6)}</b></span>
      </p>
    </div>
  );
}
