import { describe, expect, it } from "vitest";
import type { Account } from "./api";
import { dicts } from "./i18n";
import { keyState } from "./KeyCheck";

const base: Account = { id: 1, exchange: "okx", label: "A", account_kind: "okx", ip_restricted: true, created_at: 0, last_sync_at: null, sync_error: null, trades: 0, syncing: false, history_running: false };

describe("keyState", () => {
  it("an account never re-checked is ok", () => expect(keyState(base)).toBe("ok"));
  it("follows the last check", () => {
    expect(keyState({ ...base, key_check: { state: "unsafe", checked_at: 1, problems: [], error: null, error_at: null } })).toBe("unsafe");
    expect(keyState({ ...base, key_check: { state: "invalid", checked_at: 1, problems: [], error: null, error_at: null } })).toBe("invalid");
  });
});

describe("key check strings", () => {
  it("both languages say what to do", () => {
    expect(dicts.en.keyUnsafeTitle).toContain("create a new read-only key");
    expect(dicts.zh.keyUnsafeTitle).toContain("请新建只读 Key");
  });
  it("every error kind the server sends has a label", () => {
    for (const k of ["network", "rate_limited", "server_error", "clock", "restricted", "timeout", "unexpected_answer", "internal"]) {
      expect(dicts.en).toHaveProperty(`keyErr_${k}`);
      expect(dicts.zh).toHaveProperty(`keyErr_${k}`);
    }
  });
});
