import { describe, expect, it } from "vitest";
import { sparkPath } from "../../plugins/ai-all/client/spark";
import { deltaOf, undoOf } from "../../plugins/ai-coach/client/diff";
import { mean, trendOf } from "../../plugins/ai-mind/client/trend";
import { tipOf, verdictOf } from "../../plugins/ai-precedent/client/verdict";
import { checkConnection, usedShare } from "./aiForm";

const base = { protocol: "openai" as const, base_url: "https://api.deepseek.com", model: "deepseek-chat", key: "", keySaved: true, removeKey: false };

describe("checkConnection", () => {
  it("passes a preset with a saved key", () => {
    expect(checkConnection(base)).toEqual({ errors: {}, warnings: {} });
  });
  it("needs a key when none is saved", () => {
    expect(checkConnection({ ...base, keySaved: false }).errors.key).toBe("aiErrKeyEmpty");
  });
  it("rejects keys with spaces and short keys", () => {
    expect(checkConnection({ ...base, key: "sk-abc 123456" }).errors.key).toBe("aiErrKeySpace");
    expect(checkConnection({ ...base, key: "sk-1" }).errors.key).toBe("aiErrKeyShort");
  });
  it("warns on a key that doesn't look like the provider's", () => {
    const r = checkConnection({ ...base, protocol: "anthropic", key: "sk-abcdefghijk" });
    expect(r.errors.key).toBeUndefined();
    expect(r.warnings.key).toBe("aiWarnKey_anthropic");
    expect(checkConnection({ ...base, protocol: "anthropic", key: "sk-ant-abcdefgh" }).warnings.key).toBeUndefined();
    expect(checkConnection({ ...base, protocol: "gemini", key: "xyzxyzxyzxyz" }).warnings.key).toBe("aiWarnKey_gemini");
  });
  it("checks the address", () => {
    expect(checkConnection({ ...base, base_url: "" }).errors.base_url).toBe("aiErrUrlEmpty");
    expect(checkConnection({ ...base, base_url: "api.openai.com" }).errors.base_url).toBe("aiErrUrlBad");
    expect(checkConnection({ ...base, base_url: "http://api.openai.com/v1" }).errors.base_url).toBe("aiErrUrlHttps");
    expect(checkConnection({ ...base, base_url: "https://api.openai.com/v1/chat/completions" }).errors.base_url).toBe("aiErrUrlTail_openai");
    expect(checkConnection({ ...base, protocol: "anthropic", base_url: "https://api.anthropic.com/v1/messages" }).errors.base_url).toBe("aiErrUrlTail_anthropic");
  });
  it("needs a model name without spaces", () => {
    expect(checkConnection({ ...base, model: " " }).errors.model).toBe("aiErrModelEmpty");
    expect(checkConnection({ ...base, model: "deepseek chat" }).errors.model).toBe("aiErrModelSpace");
  });
  it("checks nothing when the key is being removed", () => {
    expect(checkConnection({ ...base, model: "", base_url: "", removeKey: true }).errors).toEqual({});
  });
});

describe("usedShare", () => {
  it("is the share of the daily limit, clamped", () => {
    expect(usedShare(4, 50)).toBeCloseTo(0.08);
    expect(usedShare(80, 50)).toBe(1);
    expect(usedShare(5, 0)).toBe(0);
  });
});

describe("sparkPath", () => {
  it("fits the values into the box", () => {
    const s = sparkPath([1, 3, 5], 106, 26);
    expect(s.points.map((p) => [p.x, p.y])).toEqual([
      [3, 23],
      [53, 13],
      [103, 3],
    ]);
    expect(s.line).toBe("M3,23L53,13L103,3");
  });
  it("breaks at a gap, or bridges it", () => {
    expect(sparkPath([1, null, 2, 3], 100, 20).line.match(/M/g)).toHaveLength(2);
    expect(sparkPath([1, null, 2, 3], 100, 20, undefined, undefined, true).line.match(/M/g)).toHaveLength(1);
  });
  it("puts a flat series in the middle and uses a fixed scale", () => {
    expect(sparkPath([2, 2], 50, 20).points.every((p) => p.y === 10)).toBe(true);
    expect(sparkPath([5], 50, 26, 1, 5).points[0]).toEqual({ i: 0, x: 25, y: 3 });
  });
});

describe("trendOf", () => {
  it("lays check-ins on the last n days, newest of a day first", () => {
    const tr = trendOf(
      [
        { day: 100, mood: 4, sleep: 3, stress: 2 },
        { day: 100, mood: 1, sleep: 1, stress: 1 },
        { day: 98, mood: 2, sleep: 2, stress: 5 },
        { day: 80, mood: 5, sleep: 5, stress: 5 },
      ],
      100,
      4,
    );
    expect(tr.days).toEqual([97, 98, 99, 100]);
    expect(tr.mood).toEqual([null, 2, null, 4]);
    expect(tr.count).toBe(2);
    expect(mean(tr.stress)).toBe(3.5);
    expect(mean([null])).toBeNull();
  });
  it("reads the day from ts when day is missing", () => {
    expect(trendOf([{ ts: 100 * 86_400_000 + 5, mood: 3, sleep: 3, stress: 3 }], 100, 1).mood).toEqual([3]);
  });
});

describe("coach diff", () => {
  it("describes each kind of change", () => {
    expect(deltaOf(50, 75)).toEqual({ kind: "up", pct: 50 });
    expect(deltaOf(150, 100)).toEqual({ kind: "down", pct: -33 });
    expect(deltaOf(0, 10)).toEqual({ kind: "up", pct: null });
    expect(deltaOf(false, true)).toEqual({ kind: "on" });
    expect(deltaOf(true, false)).toEqual({ kind: "off" });
    expect(deltaOf(["BTC"], ["BTC", "ETH"])).toEqual({ kind: "list", added: ["ETH"], removed: [] });
    expect(deltaOf([], [])).toEqual({ kind: "same" });
    expect(deltaOf(5, 5)).toEqual({ kind: "same" });
  });
  it("undoes applied changes", () => {
    expect(undoOf([{ field: "max_loss_usd", from: 50 }, { field: "watchlist", from: [] }])).toEqual([
      { field: "max_loss_usd", to: 50 },
      { field: "watchlist", to: [] },
    ]);
  });
});

describe("precedent verdict", () => {
  it("needs enough similar trades", () => {
    expect(verdictOf({ similar: 5, bad: true })).toBe("thin");
    expect(verdictOf({ similar: 19, bad: true })).toBe("bad");
    expect(verdictOf({ similar: 19, bad: false })).toBe("ok");
  });
  it("finds the tip", () => {
    expect(tipOf("…\n💡 Size down.")).toBe("Size down.");
    expect(tipOf("no tip")).toBeNull();
    expect(tipOf(null)).toBeNull();
  });
});
