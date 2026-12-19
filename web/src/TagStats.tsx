// Tag stats on the trades page: per tag, over the trades in view. The note editor itself is journal.notes's
// browser part (plugins/journal-notes/client).
import { useMemo } from "react";
import { type TripRow } from "./api";
import { money, tone } from "./format";
import { useT } from "./i18n";
import { formatR, isPreset, noteId, riskOf, type Journal } from "./journal";

export function useTagLabel() {
  const t = useT();
  return (tag: string) => (isPreset(tag) ? t(`tag_${tag}`) : tag);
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
