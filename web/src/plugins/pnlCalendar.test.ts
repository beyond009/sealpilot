import { describe, expect, it } from "vitest";
import {
  buildMonthGrid,
  buildYearHeatmap,
  computeMonthStats,
  computeScale,
  heatStrength,
  tradeHashLink,
  type CalendarData,
  type DayCell,
  type DayDetail,
} from "../../../plugins/pnl-calendar/client/calendar-math";
import demo from "../../../plugins/pnl-calendar/client/demo";
import { TRIPS } from "../demo/data";

function cell(date: string, net: number, n = 1, wins = net > 0 ? 1 : 0, broken = 0): DayCell {
  return { date, n, wins, losses: n - wins, net, gross: net, fee: 0, funding: 0, broken };
}

describe("sealpilot.pnl-calendar math", () => {
  it("builds month grids for monday and sunday starts including leap February", () => {
    // 2024-02-01 is a Thursday; 29 days total (leap year).
    const days = new Map<string, DayCell>([
      ["2024-02-01", cell("2024-02-01", 100, 2, 2, 0)],
      ["2024-02-15", cell("2024-02-15", -40, 1, 0, 1)],
      ["2024-02-29", cell("2024-02-29", 25, 3, 2, 0)],
    ]);

    const mon = buildMonthGrid(2024, 2, days, "monday");
    expect(mon.length).toBe(5);
    expect(mon[0].cells[3].date).toBe("2024-02-01");
    expect(mon.every((w) => w.cells.length === 7)).toBe(true);
    expect(mon.reduce((s, w) => s + w.summary.net, 0)).toBeCloseTo(85);
    expect(mon.reduce((s, w) => s + w.summary.n, 0)).toBe(6);

    const sun = buildMonthGrid(2024, 2, days, "sunday");
    expect(sun[0].cells[4].date).toBe("2024-02-01");
    expect(sun.every((w) => w.cells.length === 7)).toBe(true);
    expect(sun.reduce((s, w) => s + w.summary.net, 0)).toBeCloseTo(85);

    const stats = computeMonthStats(2024, 2, days);
    expect(stats.tradingDays).toBe(3);
    expect(stats.winDays).toBe(2);
    expect(stats.lossDays).toBe(1);
    expect(stats.dayWinRate).toBeCloseTo(2 / 3);
    expect(stats.bestDay?.date).toBe("2024-02-01");
    expect(stats.worstDay?.date).toBe("2024-02-15");
    expect(stats.broken).toBe(1);
  });

  it("builds yearly heatmaps covering normal and leap years", () => {
    const days = new Map<string, DayCell>([
      ["2024-01-01", cell("2024-01-01", 50)],
      ["2024-12-31", cell("2024-12-31", -20)],
    ]);
    const leap = buildYearHeatmap(2024, days, "monday");
    const leapCells = leap.weeks.flat().filter((c) => c !== null);
    expect(leapCells).toHaveLength(366);
    expect(leap.months).toHaveLength(12);
    expect(leap.stats.net).toBeCloseTo(30);

    const normal = buildYearHeatmap(2026, new Map(), "sunday");
    const normalCells = normal.weeks.flat().filter((c) => c !== null);
    expect(normalCells).toHaveLength(365);
    expect(normal.months).toHaveLength(12);
  });

  it("dampens outlier days when computing heat scale and strength", () => {
    const vals = [...Array.from({ length: 19 }, () => 100), 10_000];
    const scale = computeScale(vals);
    expect(scale).toBeLessThan(10_000);
    expect(heatStrength(0, scale)).toBe(0);
    expect(heatStrength(10_000, scale)).toBe(1);
    expect(heatStrength(50, scale)).toBeGreaterThan(0);
    expect(heatStrength(50, scale)).toBeLessThan(1);
  });

  it("formats trade jump links matching Trades.tsx hash format", () => {
    expect(tradeHashLink({ account_id: 2, base: "BTC", dir: "long", opened_ms: 1700000000000 })).toBe(
      "#trades/t/2/BTC/long/1700000000000",
    );
    expect(tradeHashLink({ account_id: 1, base: "A/B", dir: "short", opened_ms: 42 })).toBe(
      "#trades/t/1/A%2FB/short/42",
    );
  });
});

describe("sealpilot.pnl-calendar demo handler", () => {
  const env = {
    lang: () => "en" as const,
    ai: () => {
      throw new Error("unused");
    },
    setAi: () => {},
    rules: () => {
      throw new Error("unused");
    },
    setRules: () => {},
    ndjson: () => {
      throw new Error("unused");
    },
    refuse: () => {
      throw new Error("refused");
    },
  };

  it("aggregates demo TRIPS, respects account filter, and returns day detail sorted newest first", () => {
    const cal = demo.route!("GET /calendar", new URLSearchParams("tz=0"), {}, env) as CalendarData;
    expect(cal.days.length).toBeGreaterThan(0);
    expect(cal.min_date).toBe(cal.days[0].date);
    expect(cal.max_date).toBe(cal.days[cal.days.length - 1].date);

    const expectedTotal = TRIPS.reduce((s, t) => s + t.net, 0);
    const calTotal = cal.days.reduce((s, d) => s + d.net, 0);
    expect(calTotal).toBeCloseTo(expectedTotal, 0);

    const acc1 = demo.route!("GET /calendar", new URLSearchParams("tz=0&account=1"), {}, env) as CalendarData;
    const expectedAcc1 = TRIPS.filter((t) => t.account_id === 1).reduce((s, t) => s + t.net, 0);
    expect(acc1.days.reduce((s, d) => s + d.net, 0)).toBeCloseTo(expectedAcc1, 0);

    const sampleDay = cal.days[cal.days.length - 1];
    const detail = demo.route!("GET /day", new URLSearchParams(`date=${sampleDay.date}&tz=0`), {}, env) as DayDetail;
    expect(detail.date).toBe(sampleDay.date);
    expect(detail.summary.n).toBe(sampleDay.n);
    expect(detail.summary.net).toBeCloseTo(sampleDay.net, 2);
    for (let i = 1; i < detail.trades.length; i++) {
      expect(detail.trades[i - 1].closed_ms).toBeGreaterThanOrEqual(detail.trades[i].closed_ms);
    }
  });
});
