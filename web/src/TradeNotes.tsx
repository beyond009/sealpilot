import { useState } from "react";
import { errorText, type TripRow } from "./api";
import { money, price } from "./format";
import { useT } from "./i18n";
import { MAX_NOTE_LENGTH, MAX_TAG_LENGTH, MAX_TAGS_PER_TRADE, PRESET_TAGS, formatR, isPreset, noteId, riskOf, type Journal } from "./journal";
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
  const risk = riskOf(trip, note.stop);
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
            placeholder={t("notesStopPlaceholder", { px: price(trip.entry_px) })}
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
              {t("notesStopRisk", { risk: money(-risk.risk) })} <b className="fig">{risk.r === null ? "—" : formatR(risk.r)}</b>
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
