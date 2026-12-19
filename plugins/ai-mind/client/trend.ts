// The check-in trend: the last `n` days as one value per day (null where there was no check-in), oldest first.

export type TrendCheckin = { day?: number; ts?: number; mood: number; sleep: number; stress: number };
export type Trend = { days: number[]; mood: (number | null)[]; sleep: (number | null)[]; stress: (number | null)[]; count: number };

const dayOf = (c: TrendCheckin) => c.day ?? (c.ts != null ? Math.floor(c.ts / 86_400_000) : null);

export function trendOf(recent: TrendCheckin[], today: number, n = 14): Trend {
  const days = Array.from({ length: n }, (_, i) => today - (n - 1 - i));
  const byDay = new Map<number, TrendCheckin>();
  for (const c of recent) {
    const d = dayOf(c);
    // The newest check-in of a day wins (the list comes newest first).
    if (d != null && !byDay.has(d)) byDay.set(d, c);
  }
  const pick = (k: "mood" | "sleep" | "stress") => days.map((d) => byDay.get(d)?.[k] ?? null);
  return { days, mood: pick("mood"), sleep: pick("sleep"), stress: pick("stress"), count: days.filter((d) => byDay.has(d)).length };
}

/** The mean of the values present, or null. */
export function mean(xs: (number | null)[]) {
  const v = xs.filter((x): x is number => x != null);
  return v.length ? v.reduce((a, b) => a + b, 0) / v.length : null;
}
