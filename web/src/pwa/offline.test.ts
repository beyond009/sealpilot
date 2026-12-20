import { beforeEach, describe, expect, it } from "vitest";
import { MAX_OFFLINE_AGE_MS, dropsKept, keepable, noteApiAnswer, noteNetworkFailure, offlineErrorBody, offlineStore, offlineTime, usableKept } from "./offline";

describe("offline fallback", () => {
  const now = Date.UTC(2026, 11, 20, 12, 0);

  it("uses a kept answer only when it is recent and successful", () => {
    expect(usableKept({ cachedAt: now - 60_000, status: 200 }, now)).toBe(true);
    expect(usableKept({ cachedAt: now - MAX_OFFLINE_AGE_MS, status: 200 }, now)).toBe(true);
    expect(usableKept({ cachedAt: now - MAX_OFFLINE_AGE_MS - 1, status: 200 }, now)).toBe(false);
    expect(usableKept({ cachedAt: now - 1000, status: 500 }, now)).toBe(false);
    expect(usableKept({ cachedAt: now + 60_000, status: 200 }, now)).toBe(false);
    expect(usableKept({ cachedAt: NaN, status: 200 }, now)).toBe(false);
    expect(usableKept(undefined, now)).toBe(false);
  });

  it("keeps only successful JSON answers, and drops everything on 401/403", () => {
    expect(keepable(200, "application/json")).toBe(true);
    expect(keepable(200, "application/json; charset=utf-8")).toBe(true);
    expect(keepable(200, "text/html")).toBe(false);
    expect(keepable(200, null)).toBe(false);
    expect(keepable(401, "application/json")).toBe(false);
    expect(keepable(503, "application/json")).toBe(false);
    expect(dropsKept(401)).toBe(true);
    expect(dropsKept(403)).toBe(true);
    expect(dropsKept(500)).toBe(false);
  });

  it("answers with a recognisable offline error", () => {
    expect(offlineErrorBody(123)).toEqual({ error: "offline", offline: true, cached_at: 123 });
    expect(offlineErrorBody(null).cached_at).toBeNull();
  });

  it("formats the time of the data: HH:MM today, MM-DD HH:MM otherwise", () => {
    const today = new Date(2026, 11, 20, 14, 5).getTime();
    expect(offlineTime(today, new Date(2026, 11, 20, 18, 0).getTime())).toBe("14:05");
    expect(offlineTime(new Date(2026, 11, 18, 9, 7).getTime(), today)).toBe("12-18 09:07");
  });
});

describe("offline state on the page", () => {
  beforeEach(() => offlineStore.reset());

  it("goes offline on a cached answer with the oldest time on screen, back online on a live one", () => {
    noteApiAnswer(String(5000));
    expect(offlineStore.get()).toEqual({ offline: true, since: 5000 });
    noteApiAnswer(String(9000));
    expect(offlineStore.get()).toEqual({ offline: true, since: 5000 });
    noteApiAnswer(String(3000));
    expect(offlineStore.get()).toEqual({ offline: true, since: 3000 });
    noteApiAnswer(null);
    expect(offlineStore.get()).toEqual({ offline: false });
  });

  it("an answer with nothing kept marks offline without a time, a later kept answer adds it", () => {
    noteApiAnswer("0");
    expect(offlineStore.get()).toEqual({ offline: true, since: 0 });
    noteApiAnswer("7000");
    expect(offlineStore.get()).toEqual({ offline: true, since: 7000 });
    noteApiAnswer("0");
    expect(offlineStore.get()).toEqual({ offline: true, since: 7000 });
  });

  it("a failed request with no worker marks offline; listeners hear each change once", () => {
    let calls = 0;
    const off = offlineStore.subscribe(() => calls++);
    noteNetworkFailure();
    noteNetworkFailure();
    expect(offlineStore.get()).toEqual({ offline: true, since: 0 });
    expect(calls).toBe(1);
    noteApiAnswer(null);
    noteApiAnswer(null);
    expect(calls).toBe(2);
    off();
  });
});
