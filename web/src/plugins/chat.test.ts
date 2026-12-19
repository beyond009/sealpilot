// The AI chat's composer keys, auto-scroll, reveal pace, NDJSON lines and lookup steps
// (plugins/ai-all/client/chat-logic.ts).
import { describe, expect, it } from "vitest";
import { applyEvent, charHint, composerKey, distanceFromEnd, MAX_CHARS, NEAR_END, nextFollow, nextReveal, splitLines, type Step } from "../../../plugins/ai-all/client/chat-logic";

describe("composer keys", () => {
  it("sends on Enter", () => expect(composerKey({ key: "Enter" })).toBe("send"));
  it("adds a line on Shift+Enter", () => expect(composerKey({ key: "Enter", shiftKey: true })).toBe("newline"));
  it("leaves Enter to the input method while it composes", () => {
    expect(composerKey({ key: "Enter", isComposing: true })).toBe("none");
    expect(composerKey({ key: "Enter", isComposing: true, shiftKey: true })).toBe("none");
  });
  it("treats Safari's keyCode 229 (the IME's Enter) as composing", () => expect(composerKey({ key: "Enter", keyCode: 229 })).toBe("none"));
  it("ignores other keys", () => {
    expect(composerKey({ key: "a" })).toBe("none");
    expect(composerKey({ key: "Process" })).toBe("none");
  });
});

describe("character hint", () => {
  it("stays quiet for short questions", () => expect(charHint(200)).toEqual({ show: false, over: false }));
  it("counts near the limit and refuses past it", () => {
    expect(charHint(6500)).toEqual({ show: true, over: false });
    expect(charHint(MAX_CHARS + 1)).toEqual({ show: true, over: true });
  });
});

describe("auto-scroll", () => {
  const m = (top: number) => ({ top, viewport: 800, height: 3000 });
  it("measures the distance to the end", () => {
    expect(distanceFromEnd(m(2200))).toBe(0);
    expect(distanceFromEnd(m(1000))).toBe(1200);
  });
  it("follows when at the end", () => expect(nextFollow(1000, false, m(2200 - NEAR_END + 10))).toBe(true));
  it("stops following when the reader scrolls up", () => expect(nextFollow(2200, true, m(1500))).toBe(false));
  it("keeps following while the content grows under a still reader", () => expect(nextFollow(2000, true, { top: 2000, viewport: 800, height: 3400 })).toBe(true));
  it("stays paused when the reader scrolls down but is not back at the end", () => expect(nextFollow(1000, false, m(1400))).toBe(false));
  it("ignores a pixel of jitter", () => expect(nextFollow(1500, true, m(1499))).toBe(true));
});

describe("reveal", () => {
  it("never goes past the text or backwards", () => {
    expect(nextReveal(10, 10, 16)).toBe(10);
    expect(nextReveal(0, 5, 1000)).toBe(5);
    expect(nextReveal(3, 100, 0)).toBe(4);
  });
  it("catches up with a long answer in about 1.5 s", () => {
    let shown = 0;
    let ms = 0;
    while (shown < 3000) {
      shown = nextReveal(shown, 3000, 16);
      ms += 16;
    }
    expect(ms).toBeLessThan(6000);
  });
});

describe("NDJSON lines", () => {
  it("keeps the unfinished line for later", () => {
    expect(splitLines('{"a":1}\n{"b":')).toEqual({ lines: ['{"a":1}'], rest: '{"b":' });
    expect(splitLines('\n{"a":1}\n\n')).toEqual({ lines: ['{"a":1}'], rest: "" });
  });
});

describe("lookup steps", () => {
  it("ends a lookup when the next starts, with a count when the server gives one", () => {
    let s: Step[] = [];
    s = applyEvent(s, { type: "tool", name: "trade_stats", args: { group_by: "rule" } });
    expect(s).toEqual([{ name: "trade_stats", args: { group_by: "rule" }, done: false }]);
    s = applyEvent(s, { type: "tool_done", name: "trade_stats", count: 8 });
    expect(s[0]).toMatchObject({ done: true, count: 8 });
    s = applyEvent(s, { type: "tool", name: "list_trades" });
    s = applyEvent(s, { type: "tool", name: "alerts" });
    expect(s.map((x) => x.done)).toEqual([true, true, false]);
    s = applyEvent(s, { type: "delta", text: "Hi" });
    expect(s.every((x) => x.done)).toBe(true);
  });
  it("ignores a result for no running lookup", () => {
    const s: Step[] = [{ name: "alerts", args: {}, done: true }];
    expect(applyEvent(s, { type: "tool_done", name: "alerts", count: 3 })).toBe(s);
  });
});
