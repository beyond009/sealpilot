import { describe, expect, it } from "vitest";
import {
  alertStatus,
  applyOffsetPct,
  distancePct,
  exchangeHint,
  filterAlerts,
  formatInputPrice,
  losslessInputPrice,
  suggestDirection,
  type PriceAlertItem,
  type PriceAlertsPayload,
} from "../../../plugins/price-alerts/client/math";
import demo from "../../../plugins/price-alerts/client/demo";
import type { DemoEnv } from "../demo/plugins";

const env = {
  lang: () => "en",
  ai: () => {
    throw new Error("unused");
  },
  setAi: () => {},
  rules: () => {
    throw new Error("unused");
  },
  setRules: () => {},
  ndjson: (x: unknown[]) => x,
  refuse: (m?: string): never => {
    throw new Error(m ?? "refused");
  },
} satisfies DemoEnv;

function makeAlert(overrides: Partial<PriceAlertItem>): PriceAlertItem {
  return {
    id: 1,
    exchange: "okx",
    inst: "BTC-USDT-SWAP",
    direction: "above",
    target_px: 100_000,
    mode: "once",
    cooldown_min: 60,
    note: "",
    enabled: true,
    disabled_reason: null,
    trigger_count: 0,
    last_triggered_at: null,
    last_triggered_px: null,
    created_at: 1,
    updated_at: 1,
    current_px: 96_000,
    current_px_at: 1,
    distance_pct: null,
    ...overrides,
  };
}

describe("sealpilot.price-alerts math", () => {
  it("computes signed distance and direction suggestions", () => {
    expect(distancePct(100, 105)).toBeCloseTo(0.05);
    expect(distancePct(100, 90)).toBeCloseTo(-0.1);
    expect(distancePct(null, 105)).toBeNull();
    expect(distancePct(0, 105)).toBeNull();
    expect(suggestDirection(100, 105)).toBe("above");
    expect(suggestDirection(100, 100)).toBe("above");
    expect(suggestDirection(100, 95)).toBe("below");
  });

  it("applies percentage offsets with sensible rounding", () => {
    expect(applyOffsetPct(96_000, 2)).toBe(97_920);
    expect(applyOffsetPct(100, -5)).toBe(95);
    expect(applyOffsetPct(0.025, 4)).toBeCloseTo(0.026, 6);
    expect(formatInputPrice(96_500.0)).toBe("96500");
    expect(formatInputPrice(0.025)).toBe("0.025");
    expect(exchangeHint("hyperliquid")).toBe("BTC");
    expect(exchangeHint("okx")).toBe("BTC-USDT-SWAP");
  });

  it("keeps edited targets exact without exponents", () => {
    expect(losslessInputPrice(1.23456)).toBe("1.23456");
    expect(losslessInputPrice(0.00001234)).toBe("0.00001234");
    expect(losslessInputPrice(1.23456e-9)).toBe("0.00000000123456");
    for (const px of [1.234567891234567, Number.MIN_VALUE, 1.234e25]) {
      expect(losslessInputPrice(px)).not.toContain("e");
      expect(Number(losslessInputPrice(px))).toBe(px);
    }
  });

  it("classifies and filters alert statuses", () => {
    const active = makeAlert({ id: 1, enabled: true, mode: "once", trigger_count: 0 });
    const triggered = makeAlert({ id: 2, enabled: false, mode: "once", trigger_count: 1 });
    const paused = makeAlert({ id: 3, enabled: false, mode: "once", trigger_count: 0 });
    const repeatOff = makeAlert({ id: 4, enabled: false, mode: "repeat", trigger_count: 3 });

    expect(alertStatus(active)).toBe("active");
    expect(alertStatus(triggered)).toBe("triggered");
    expect(alertStatus({ ...triggered, disabled_reason: "manual" })).toBe("paused");
    expect(alertStatus({ ...paused, disabled_reason: "triggered" })).toBe("triggered");
    expect(alertStatus(paused)).toBe("paused");
    expect(alertStatus(repeatOff)).toBe("paused");

    const all = [active, triggered, paused, repeatOff];
    expect(filterAlerts(all, "all")).toHaveLength(4);
    expect(filterAlerts(all, "active").map((a) => a.id)).toEqual([1]);
    expect(filterAlerts(all, "triggered").map((a) => a.id)).toEqual([2]);
    expect(filterAlerts(all, "paused").map((a) => a.id)).toEqual([3, 4]);
  });
});

describe("sealpilot.price-alerts demo handler", () => {
  it("supports list, create, update, delete, and clear history", () => {
    const init = demo.route!("GET /alerts", new URLSearchParams(), {}, env) as PriceAlertsPayload;
    expect(init.alerts.length).toBeGreaterThanOrEqual(3);
    expect(init.streams.okx?.status).toBe("live");

    const created = demo.route!(
      "POST /alerts",
      new URLSearchParams(),
      {
        exchange: "hyperliquid",
        inst: "kPEPE",
        direction: "above",
        target_px: 0.03,
        mode: "repeat",
        cooldown_min: 15,
        note: "demo test",
      },
      env,
    ) as PriceAlertItem;
    expect(created.inst).toBe("kPEPE");
    expect(created.mode).toBe("repeat");

    const updated = demo.route!(
      `PUT /alerts/${created.id}`,
      new URLSearchParams(),
      { target_px: 0.035, enabled: false },
      env,
    ) as PriceAlertItem;
    expect(updated.target_px).toBe(0.035);
    expect(updated.enabled).toBe(false);
    expect(updated.disabled_reason).toBe("manual");

    const deleted = demo.route!(`DELETE /alerts/${created.id}`, new URLSearchParams(), {}, env) as { ok: boolean };
    expect(deleted.ok).toBe(true);

    const after = demo.route!("GET /alerts", new URLSearchParams(), {}, env) as PriceAlertsPayload;
    expect(after.alerts.some((a) => a.id === created.id)).toBe(false);

    const cleared = demo.route!("DELETE /history", new URLSearchParams(), {}, env) as { deleted: number };
    expect(cleared.deleted).toBeGreaterThan(0);
  });
});
