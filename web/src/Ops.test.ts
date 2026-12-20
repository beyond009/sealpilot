import { describe, expect, it } from "vitest";
import { pillState, type OpsStatus } from "./Ops";
import { dicts } from "./i18n";
import { opsStatus, selftest, setWeekly } from "./demo/ops";

const base = (): OpsStatus => opsStatus();

describe("monitor pill", () => {
  it("says ok, stalled, or that a stream is down, and hides with nothing to watch", () => {
    expect(pillState(null)).toBeNull();
    expect(pillState(base())).toBe("ok");
    const s = base();
    expect(pillState({ ...s, monitor: { ...s.monitor, state: "stalled" }, streams_down: [1] })).toBe("stalled");
    expect(pillState({ ...s, streams_down: [2] })).toBe("stream");
    expect(pillState({ ...s, monitor: { ...s.monitor, state: "idle" } })).toBeNull();
  });
});

describe("demo self-test", () => {
  it("answers every stage with the demo's channels and prefixes every line", () => {
    const chans = [
      { id: 1, kind: "telegram" as const, label: "Phone", enabled: true },
      { id: 2, kind: "email" as const, label: "Mail", enabled: false },
    ];
    for (const zh of [false, true]) {
      const r = selftest(zh, chans, 50);
      expect(r.stages.map((s) => s.id)).toEqual(["event", "engines", "sink", "notify", "report"]);
      expect(r.ok).toBe(true);
      expect(r.channels.map((c) => c.label)).toEqual(["Phone"]);
      const p = zh ? "[测试] " : "[TEST] ";
      for (const l of [...r.message.split("\n"), ...r.report.split("\n")].filter(Boolean)) expect(l.startsWith(p)).toBe(true);
    }
    expect(selftest(false, [], 50).stages.find((s) => s.id === "notify")!.ok).toBe(false);
    expect(opsStatus().selftest.last).not.toBeNull();
  });

  it("keeps the weekly schedule off until turned on", () => {
    expect(opsStatus().selftest.weekly).toBe(false);
    expect(setWeekly(true).next_ms).toBeGreaterThan(Date.now());
    expect(setWeekly(false).next_ms).toBeNull();
  });
});

describe("strings", () => {
  it("names every stage and pill state in both languages", () => {
    for (const k of ["stage_event", "stage_engines", "stage_sink", "stage_notify", "stage_report", "opsPill_ok", "opsPill_stalled", "opsPill_stream"]) {
      expect((dicts.en as Record<string, string>)[k]).toBeTruthy();
      expect((dicts.zh as Record<string, string>)[k]).toBeTruthy();
    }
  });
});
