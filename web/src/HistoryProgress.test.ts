import { describe, expect, it } from "vitest";
import { historyStep } from "./HistoryProgress";
import type { HistoryJob } from "./api";

const YEAR = 365 * 86_400_000;
const NOW = Date.UTC(2026, 11, 19);
const job = (kind: string, y: number, status: string): HistoryJob => ({ kind, start_ms: NOW - (y + 1) * YEAR + 1, end_ms: NOW - y * YEAR, status, rows: null, message: null, requested_at: NOW });

describe("historyStep", () => {
  it("counts the years back to Binance's first futures data", () => {
    expect(historyStep([], NOW)).toEqual({ done: 0, total: 8, current: null });
  });

  it("counts a year done when both of its files are, and names the year in progress", () => {
    const jobs = [job("trade", 1, "waiting"), job("income", 0, "done"), job("trade", 0, "done"), job("note", 0, "stopped")];
    const s = historyStep(jobs, NOW);
    expect(s.done).toBe(1);
    expect(s.current?.end).toBe(NOW - YEAR);
  });

  it("a failed year is not the one in progress", () => {
    const s = historyStep([job("trade", 0, "failed")], NOW);
    expect(s).toMatchObject({ done: 0, current: null });
  });
});
