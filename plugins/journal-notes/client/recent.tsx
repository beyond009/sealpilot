// journal.notes on the live page (slot live.section, key "recent-closes"): the trades closed in the last day, each
// opening to its notes, so they are written while fresh. Moved here from the app's LiveJournal.tsx. The page passes
// `label` (an account's name) and `Chart` (its trade chart, which loads on demand); in a sandbox both are absent.
import { useT } from "@sealpilot/plugin-client";
import { useEffect, useState, type ComponentType } from "react";
import { api, type TripRow } from "../../../web/src/api";
import { dateTime, money, tone } from "../../../web/src/format";
import { isReviewed, noteId, planWritten } from "../../../web/src/journal-core";
import { TradeNotes } from "./notes";
import { useNotes } from "./store";

const DAY_MS = 86_400_000;

export interface RecentProps {
  label?: (id: number) => string;
  Chart?: ComponentType<{ trip: TripRow }>;
}

/** Trades closed in the last 24 hours, with a mark for the ones still without notes; each opens to its notes. */
export function RecentCloses({ label, Chart }: RecentProps) {
  const t = useT();
  const journal = useNotes();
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
                <span className="muted small">{label?.(r.account_id) ?? ""}</span>
                <span className="muted small">{dateTime(r.closed_ms).slice(5, 16)}</span>
                {planned ? <span className="muted small">{t("recentHadPlan")}</span> : null}
                <span className={`r-net ${tone(r.net)}`}>{money(r.net)}</span>
                <span className="link-text">{done ? t("recentEdit") : t("recentWrite")}</span>
              </button>
              {open === id && (
                <div className="recent-detail">
                  {Chart ? <Chart trip={r} /> : null}
                  <TradeNotes trip={r} />
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
