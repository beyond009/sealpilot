// The Live page's alert text must be the server's, word for word: checked against every alert the golden run
// stored (tests/fixtures/golden/snapshots/live, rendered by the server in English and, from step 7, Chinese).
import { describe, expect, it } from "vitest";
import { alertText, usd } from "./alertText";

const FILES = import.meta.glob<unknown>("../../tests/fixtures/golden/snapshots/live/*.json", { eager: true, import: "default" });

type Stored = { message: Record<string, unknown> & { type: string }; text: string };

function stored(): Stored[] {
  const out: Stored[] = [];
  const walk = (x: unknown) => {
    if (Array.isArray(x)) x.forEach(walk);
    else if (x && typeof x === "object") {
      const o = x as Record<string, unknown>;
      if (o.message && typeof o.message === "object" && typeof o.text === "string") out.push(o as unknown as Stored);
      Object.values(o).forEach(walk);
    }
  };
  Object.values(FILES).forEach(walk);
  return out;
}

describe("alertText", () => {
  it("renders every stored golden alert exactly as the server did", () => {
    const all = stored();
    expect(all.length).toBeGreaterThan(20);
    const langs = new Set<string>();
    for (const a of all) {
      const { type, ...params } = a.message;
      const en = alertText(type, params, "en");
      const zh = alertText(type, params, "zh");
      // The trial adds "(Nth time)" after some texts; the rule's own text is the start.
      const hit = [en, zh].find((t) => t !== null && a.text.startsWith(t));
      expect(hit, `${type}: ${a.text}\n en: ${en}\n zh: ${zh}`).toBeDefined();
      langs.add(hit === en ? "en" : "zh");
    }
    expect([...langs].sort()).toEqual(["en", "zh"]);
  });

  it("matches the server's money format and leaves unknown keys to the stored text", () => {
    expect(usd(-1234.5)).toBe("-1,234");
    expect(usd(12.345)).toBe("+12.35");
    expect(usd(0)).toBe("0.00");
    expect(alertText("from_another_engine", {}, "zh")).toBeNull();
  });

  it("has the engine's own wording in both languages", () => {
    const pos = { account: "OKX", inst: "BTC-USDT-SWAP", base: "BTC", dir: "long", qty: 1, entry: 100, upl: 0 };
    expect(alertText("no_stop", { pos, covered: 0, age_ms: 6 * 60_000 }, "en")).toBe("⚠️ No stop: OKX BTC-USDT-SWAP long 1 BTC @ 100, unrealized 0.00 (open for 6 min)");
    expect(alertText("no_stop", { pos, covered: 0, age_ms: 6 * 60_000 }, "zh")).toBe("⚠️ 没有止损单：OKX BTC-USDT-SWAP 多 1 BTC @ 100，浮盈 0.00（已开仓 6 分钟）");
    const trip = { account: "OKX", inst: "BTC-USDT-SWAP", dir: "long", held_ms: 2 * 3_600_000 };
    expect(alertText("loss_cap", { trip, pnl: -80, limit: 50 }, "en")).toBe("⚠️ Loss of -80.00 is above the per-trade limit of 50.00: OKX BTC-USDT-SWAP long, held 2.0 h");
    expect(alertText("liquidation_fill", { account: "OKX", inst: "BTC-USDT-SWAP", side: "sell", qty: 1, px: 90 }, "zh")).toBe("💥 强平成交：OKX BTC-USDT-SWAP 卖 1 @ 90");
  });
});
