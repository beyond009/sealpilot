// Pure date, grid, heatmap and link helpers for sealpilot.pnl-calendar.
// Always uses Date.UTC(y, m - 1, d) so local DST transitions never shift or repeat dates.

export type WeekStart = "monday" | "sunday";
export type CalendarViewMode = "month" | "year";

export type DayCell = {
  date: string;
  n: number;
  wins: number;
  losses: number;
  net: number;
  gross: number;
  fee: number;
  funding: number;
  broken: number;
};

export type CalendarConfig = {
  week_starts_on: WeekStart;
  default_view: CalendarViewMode;
  show_on_dashboard: boolean;
};

export type CalendarData = {
  tz: number;
  min_date: string | null;
  max_date: string | null;
  years: number[];
  days: DayCell[];
  config: CalendarConfig;
};

export type CalendarTrade = {
  account_id: number;
  key: string;
  inst: string;
  base: string;
  dir: "long" | "short";
  opened_ms: number;
  closed_ms: number;
  entry_px: number;
  exit_px: number;
  max_qty: number;
  notional: number;
  gross: number;
  fee: number;
  funding: number;
  net: number;
  liquidated: boolean;
  carried: boolean;
  leverage: number | null;
  adds: number | null;
  adds_loser: number | null;
  orders: number | null;
  taker_share: number | null;
  rules: string[];
};

export type DayDetail = {
  date: string;
  summary: DayCell;
  trades: CalendarTrade[];
};

export type MonthGridCell = {
  date: string;
  day: number;
  inMonth: boolean;
  data: DayCell | null;
};

export type WeekSummary = {
  key: string;
  n: number;
  wins: number;
  losses: number;
  net: number;
  tradingDays: number;
  broken: number;
};

export type MonthWeekRow = {
  cells: MonthGridCell[];
  summary: WeekSummary;
};

export type PeriodStats = {
  net: number;
  n: number;
  wins: number;
  losses: number;
  tradingDays: number;
  winDays: number;
  lossDays: number;
  flatDays: number;
  dayWinRate: number | null;
  bestDay: DayCell | null;
  worstDay: DayCell | null;
  broken: number;
};

export type YearHeatCell = {
  date: string;
  month: number;
  day: number;
  data: DayCell | null;
};

export type YearMonthLabel = {
  month: number;
  weekIndex: number;
};

export function parseYmd(s: string): { year: number; month: number; day: number } {
  const [y, m, d] = s.split("-").map(Number);
  return { year: y, month: m, day: d };
}

export function formatYmd(year: number, month: number, day: number): string {
  return `${String(year).padStart(4, "0")}-${String(month).padStart(2, "0")}-${String(day).padStart(2, "0")}`;
}

export function daysInMonth(year: number, month: number): number {
  return new Date(Date.UTC(year, month, 0)).getUTCDate();
}

/** 0..6 index aligned to `weekStartsOn`. */
export function weekdayIndex(year: number, month: number, day: number, weekStartsOn: WeekStart): number {
  const sun = new Date(Date.UTC(year, month - 1, day)).getUTCDay(); // 0=Sun..6=Sat
  return weekStartsOn === "monday" ? (sun + 6) % 7 : sun;
}

export function shiftMonth(year: number, month: number, delta: number): { year: number; month: number } {
  const total = year * 12 + (month - 1) + delta;
  return { year: Math.floor(total / 12), month: ((total % 12) + 12) % 12 + 1 };
}

export function buildMonthGrid(
  year: number,
  month: number,
  dayMap: ReadonlyMap<string, DayCell>,
  weekStartsOn: WeekStart,
): MonthWeekRow[] {
  const count = daysInMonth(year, month);
  const lead = weekdayIndex(year, month, 1, weekStartsOn);
  const prev = shiftMonth(year, month, -1);
  const prevDays = daysInMonth(prev.year, prev.month);
  const next = shiftMonth(year, month, 1);

  const flat: MonthGridCell[] = [];
  for (let i = lead - 1; i >= 0; i--) {
    const day = prevDays - i;
    flat.push({ date: formatYmd(prev.year, prev.month, day), day, inMonth: false, data: null });
  }
  for (let day = 1; day <= count; day++) {
    const date = formatYmd(year, month, day);
    flat.push({ date, day, inMonth: true, data: dayMap.get(date) ?? null });
  }
  let nextDay = 1;
  while (flat.length % 7 !== 0) {
    flat.push({ date: formatYmd(next.year, next.month, nextDay), day: nextDay, inMonth: false, data: null });
    nextDay++;
  }

  const weeks: MonthWeekRow[] = [];
  for (let i = 0; i < flat.length; i += 7) {
    const cells = flat.slice(i, i + 7);
    let n = 0;
    let wins = 0;
    let losses = 0;
    let net = 0;
    let tradingDays = 0;
    let broken = 0;
    for (const c of cells) {
      if (!c.inMonth || !c.data || c.data.n === 0) continue;
      n += c.data.n;
      wins += c.data.wins;
      losses += c.data.losses;
      net += c.data.net;
      tradingDays += 1;
      broken += c.data.broken;
    }
    weeks.push({
      cells,
      summary: { key: `${year}-${month}-w${i / 7}`, n, wins, losses, net, tradingDays, broken },
    });
  }
  return weeks;
}

function summarizeDays(cells: DayCell[]): PeriodStats {
  let net = 0;
  let n = 0;
  let wins = 0;
  let losses = 0;
  let tradingDays = 0;
  let winDays = 0;
  let lossDays = 0;
  let flatDays = 0;
  let broken = 0;
  let bestDay: DayCell | null = null;
  let worstDay: DayCell | null = null;
  for (const d of cells) {
    if (d.n === 0) continue;
    tradingDays += 1;
    n += d.n;
    wins += d.wins;
    losses += d.losses;
    net += d.net;
    broken += d.broken;
    if (d.net > 0) winDays += 1;
    else if (d.net < 0) lossDays += 1;
    else flatDays += 1;
    if (!bestDay || d.net > bestDay.net) bestDay = d;
    if (!worstDay || d.net < worstDay.net) worstDay = d;
  }
  return {
    net,
    n,
    wins,
    losses,
    tradingDays,
    winDays,
    lossDays,
    flatDays,
    dayWinRate: tradingDays > 0 ? winDays / tradingDays : null,
    bestDay,
    worstDay,
    broken,
  };
}

export function computeMonthStats(year: number, month: number, dayMap: ReadonlyMap<string, DayCell>): PeriodStats {
  const prefix = `${String(year).padStart(4, "0")}-${String(month).padStart(2, "0")}-`;
  const cells: DayCell[] = [];
  for (const [k, v] of dayMap) {
    if (k.startsWith(prefix)) cells.push(v);
  }
  return summarizeDays(cells);
}

/** 95th-percentile absolute magnitude (fallback: max) so one outlier does not flatten normal days. */
export function computeScale(values: number[]): number {
  const abs = values.map(Math.abs).filter((v) => v > 0).sort((a, b) => a - b);
  if (abs.length === 0) return 0;
  const idx = Math.min(abs.length - 1, Math.floor((abs.length - 1) * 0.95));
  return abs[idx] || abs[abs.length - 1];
}

/** Normalized intensity in [0, 1] using sqrt compression for readable mid-range shading. */
export function heatStrength(net: number, scale: number): number {
  if (net === 0 || scale <= 0) return 0;
  return Math.min(1, Math.sqrt(Math.abs(net) / scale));
}

export function cellTint(net: number, scale: number, minPct = 12, maxPct = 44): string | undefined {
  const s = heatStrength(net, scale);
  if (s === 0) return undefined;
  const pct = Math.round(minPct + s * (maxPct - minPct));
  return `color-mix(in srgb, var(${net > 0 ? "--pos" : "--neg"}) ${pct}%, transparent)`;
}

export function buildYearHeatmap(
  year: number,
  dayMap: ReadonlyMap<string, DayCell>,
  weekStartsOn: WeekStart,
): {
  weeks: (YearHeatCell | null)[][];
  months: YearMonthLabel[];
  stats: PeriodStats;
  scale: number;
} {
  const lead = weekdayIndex(year, 1, 1, weekStartsOn);
  const weeks: (YearHeatCell | null)[][] = [];
  const months: YearMonthLabel[] = [];
  const activeCells: DayCell[] = [];

  let col: (YearHeatCell | null)[] = Array.from({ length: lead }, () => null);
  let lastMonth = 0;

  for (let month = 1; month <= 12; month++) {
    const dim = daysInMonth(year, month);
    for (let day = 1; day <= dim; day++) {
      if (col.length === 7) {
        weeks.push(col);
        col = [];
      }
      if (month !== lastMonth) {
        months.push({ month, weekIndex: weeks.length });
        lastMonth = month;
      }
      const date = formatYmd(year, month, day);
      const data = dayMap.get(date) ?? null;
      if (data && data.n > 0) activeCells.push(data);
      col.push({ date, month, day, data });
    }
  }
  while (col.length < 7) col.push(null);
  weeks.push(col);

  return {
    weeks,
    months,
    stats: summarizeDays(activeCells),
    scale: computeScale(activeCells.map((c) => c.net)),
  };
}

export function tradeHashLink(t: { account_id: number; base: string; dir: string; opened_ms: number }): string {
  return `#trades/t/${t.account_id}/${encodeURIComponent(t.base)}/${t.dir}/${t.opened_ms}`;
}
