import { describe, expect, it } from "vitest";
import { benchText, signedPct } from "../../../plugins/bench/client/text";
import { strings } from "../../../plugins/bench/client/i18n";

const t = (k: string, v: Record<string, string | number> = {}) =>
  Object.entries(v).reduce((s, [n, x]) => s.split(`{${n}}`).join(String(x)), (strings.en as Record<string, string>)[k] ?? k);

describe("sealpilot.bench client", () => {
  it("signs returns like the trial page did", () => {
    expect(signedPct(0.0042)).toBe("+0.42%");
    expect(signedPct(-0.011)).toBe("−1.10%");
    expect(signedPct(null)).toBe("—");
  });
  it("writes the trial summary", () => {
    const b = { trades: 17, pending: 2, no_prices: 1, real_mean: -0.0016, control_mean: -0.0011, beat_share: 0.47, fee_side: 0.0004 };
    const s = benchText(t, b);
    expect(s).toContain("17 trades compared");
    expect(s).toContain("0.040%");
    expect(s).toContain("2 more wait");
    expect(s).toContain("1 have no OKX market");
    expect(benchText(t, { ...b, trades: 0 })).toMatch(/none yet/);
  });
});
