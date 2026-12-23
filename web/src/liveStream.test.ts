import { describe, expect, it } from "vitest";
import type { AlertRow, LiveView } from "./api";
import { dateTimeSec, holdText } from "./format";
import { applyMarksDelta, adverseDistPct, impliedStopPx, mergeAlert, priceMovePct } from "./liveStream";

function sampleView(): LiveView {
  return {
    ts: 1000,
    day_start: 0,
    day_pnl: { "1": 10 },
    daily_limit: 100,
    max_loss: 50,
    trips: [
      {
        key: "1|BTC-USDT-SWAP|long",
        account: 1,
        inst: "BTC-USDT-SWAP",
        base: "BTC",
        dir: "long",
        opened_ms: 0,
        entry: 100,
        mark: 100,
        qty: 2,
        upl: 0,
        notional: 200,
        stop_frac: 1,
        stop_loss: 10,
      },
    ],
    orders: [],
    failed: {},
    streams: { "1": true },
  };
}

describe("liveStream helpers", () => {
  it("applies matching mark deltas immutably", () => {
    const v = sampleView();
    const next = applyMarksDelta(v, 2500, [{ key: "1|BTC-USDT-SWAP|long", mark: 105, upl: 10, notional: 210 }]);
    expect(next).not.toBe(v);
    expect(next?.ts).toBe(2500);
    expect(next?.trips[0]).toMatchObject({ mark: 105, upl: 10, notional: 210 });
    expect(v.trips[0].mark).toBe(100);
  });

  it("returns same reference for empty, unmatched, or identical deltas", () => {
    const v = sampleView();
    expect(applyMarksDelta(null, 2000, [{ key: "x", mark: 1, upl: 0, notional: 1 }])).toBeNull();
    expect(applyMarksDelta(v, 2000, [])).toBe(v);
    expect(applyMarksDelta(v, 2000, [{ key: "other", mark: 1, upl: 0, notional: 1 }])).toBe(v);
    expect(applyMarksDelta(v, 2000, [{ key: "1|BTC-USDT-SWAP|long", mark: 100, upl: 0, notional: 200 }])).toBe(v);
  });

  it("merges alerts deduplicated by id, newest first, capped at limit", () => {
    const a1: AlertRow = { id: 1, ts: 10, rule: "r1", text: "first" };
    const a2: AlertRow = { id: 2, ts: 20, rule: "r2", text: "second" };
    const a3: AlertRow = { id: 3, ts: 30, rule: "r3", text: "third" };
    const m1 = mergeAlert([a1], a2);
    expect(m1.map((x) => x.id)).toEqual([2, 1]);
    const updated = mergeAlert(m1, { ...a2, text: "second-updated" });
    expect(updated.map((x) => x.text)).toEqual(["second-updated", "first"]);
    const capped = mergeAlert(updated, a3, 2);
    expect(capped.map((x) => x.id)).toEqual([3, 2]);
  });

  it("formats seconds for dateTimeSec and sub-minute holdText", () => {
    const ms = new Date(2026, 0, 2, 3, 4, 5).getTime();
    expect(dateTimeSec(ms)).toBe("2026-01-02 03:04:05");
    expect(holdText(0, "en")).toBe("0 s");
    expect(holdText(15_400, "en")).toBe("15 s");
    expect(holdText(15_400, "zh")).toBe("15 秒");
    expect(holdText(120_000, "en")).toBe("2 min");
    expect(holdText(120_000, "zh")).toBe("2 分钟");
  });

  it("computes implied stop price, adverse distance %, and directional move %", () => {
    const v = sampleView();
    const longPos = { ...v.trips[0], qty: 2, entry: 100, mark: 105, stop_frac: 0.5, stop_loss: 10 };
    // Implied stop: entry 100 - 10 / (2 * 0.5) = 90
    expect(impliedStopPx(longPos)).toBe(90);
    // Exact risk stop wins over implied
    expect(impliedStopPx(longPos, { stop_px: 95, liq_px: 80 })).toBe(95);
    expect(adverseDistPct("long", 100, 95)).toBeCloseTo(0.05, 8);
    expect(adverseDistPct("short", 100, 108)).toBeCloseTo(0.08, 8);
    expect(adverseDistPct("long", 0, 95)).toBeNull();
    expect(adverseDistPct("long", 100, null)).toBeNull();
    expect(priceMovePct("long", 100, 105)).toBeCloseTo(0.05, 8);
    expect(priceMovePct("short", 100, 95)).toBeCloseTo(0.05, 8);
    expect(priceMovePct("short", 100, 102)).toBeCloseTo(-0.02, 8);
    expect(priceMovePct("long", 0, 105)).toBeNull();
  });
});
