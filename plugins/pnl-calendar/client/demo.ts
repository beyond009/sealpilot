// The demo build's stand-in for sealpilot.pnl-calendar's backend (gathered by web/src/demo/plugins.ts).
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { TRIPS } from "../../../web/src/demo/data";
import type { DayCell } from "./calendar-math";

function localYmd(ms: number, tzMin: number): string {
  const d = new Date(ms + tzMin * 60_000);
  return `${d.getUTCFullYear()}-${String(d.getUTCMonth() + 1).padStart(2, "0")}-${String(d.getUTCDate()).padStart(2, "0")}`;
}

function round(v: number, d = 2): number {
  const m = 10 ** d;
  return Math.round(v * m) / m;
}

function emptyDay(date: string): DayCell {
  return { date, n: 0, wins: 0, losses: 0, net: 0, gross: 0, fee: 0, funding: 0, broken: 0 };
}

function filterByAccount(account: string | null) {
  if (!account) return TRIPS;
  const id = Number(account);
  return TRIPS.filter((t) => t.account_id === id);
}

const demo: PluginDemo = {
  route(key, q) {
    const tz = Math.max(-14 * 60, Math.min(14 * 60, Number(q.get("tz") ?? 0) || 0));
    const rows = filterByAccount(q.get("account"));

    if (key === "GET /calendar") {
      const byDay = new Map<string, DayCell>();
      const yearSet = new Set<number>();
      for (const r of rows) {
        const date = localYmd(r.closed_ms, tz);
        yearSet.add(Number(date.slice(0, 4)));
        const cell = byDay.get(date) ?? emptyDay(date);
        cell.n += 1;
        if (r.net > 0) cell.wins += 1;
        else cell.losses += 1;
        cell.net = round(cell.net + r.net);
        cell.gross = round(cell.gross + r.gross);
        cell.fee = round(cell.fee + r.fee);
        cell.funding = round(cell.funding + r.funding);
        if (r.rules.length > 0) cell.broken += 1;
        byDay.set(date, cell);
      }
      const days = [...byDay.values()].sort((a, b) => a.date.localeCompare(b.date));
      const years = [...yearSet].sort((a, b) => a - b);
      return {
        tz,
        min_date: days[0]?.date ?? null,
        max_date: days[days.length - 1]?.date ?? null,
        years,
        days,
        config: {
          week_starts_on: "monday",
          default_view: "month",
          show_on_dashboard: true,
        },
      };
    }

    if (key === "GET /day") {
      const date = q.get("date") ?? "";
      const summary = emptyDay(date);
      const trades = rows
        .filter((r) => localYmd(r.closed_ms, tz) === date)
        .sort((a, b) => b.closed_ms - a.closed_ms);
      for (const r of trades) {
        summary.n += 1;
        if (r.net > 0) summary.wins += 1;
        else summary.losses += 1;
        summary.net = round(summary.net + r.net);
        summary.gross = round(summary.gross + r.gross);
        summary.fee = round(summary.fee + r.fee);
        summary.funding = round(summary.funding + r.funding);
        if (r.rules.length > 0) summary.broken += 1;
      }
      return { date, summary, trades };
    }

    return undefined;
  },
};

export default demo;
