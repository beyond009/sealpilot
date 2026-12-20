import { afterEach, describe, expect, it } from "vitest";
import { act } from "react";
import { createRoot } from "react-dom/client";
import type { Account, KeyIssue } from "./api";
import { dicts, LangContext, type Lang } from "./i18n";
import { issueText, KeyProblems, keyState, problemTexts } from "./KeyCheck";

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

const CODES = ["cannot_read", "extra_permissions", "not_read_only", "can_trade", "can_transfer", "can_withdraw", "cannot_read_futures", "missing_scope", "unified_only", "key_not_listed", "permissions_hidden", "general_unknown", "withdrawal_unknown", "bad_address", "no_account", "api_wallet", "empty_account", "rejected", "scope_unverified", "account_not_listed"];
const VENUES = ["okx", "binance", "bybit", "gate", "hyperliquid", "bitget", "deribit", "coinbase", "kraken", "tastytrade", "kraken_ws"];
const binance: KeyIssue = { code: "extra_permissions", venue: "binance", detail: "enableFutures", text: "the key has more than read permission (enableFutures); turn those off" };
const cjk = /[\u4e00-\u9fff]/;

describe("key-check problems", () => {
  it("every code and every piece of advice exists in both languages", () => {
    for (const c of CODES) {
      expect(dicts.en).toHaveProperty(`kp_${c}`);
      expect(dicts.zh).toHaveProperty(`kp_${c}`);
    }
    const en = Object.keys(dicts.en).filter((k) => k.startsWith("kp"));
    const zh = Object.keys(dicts.zh).filter((k) => k.startsWith("kp"));
    expect(zh.sort()).toEqual(en.sort());
    for (const k of en.filter((k) => k.startsWith("kpa_"))) {
      // Venues may contain "_" (kraken_ws): the longest venue the key starts with.
      const rest = k.slice("kpa_".length);
      const venue = VENUES.filter((v) => rest.startsWith(`${v}_`)).sort((a, b) => b.length - a.length)[0];
      expect(venue, k).toBeDefined();
      expect(CODES).toContain(rest.slice(venue.length + 1));
    }
  });

  it("joins the problem, the exchange's words and the venue's advice", () => {
    // The same text the server keeps as the English fallback (crates/exchange/src/keyproblem.rs).
    expect(issueText("en", binance)).toBe(binance.text);
    expect(issueText("zh", binance)).toBe("Key 拥有读取以外的权限（enableFutures）；请关闭这些权限");
    expect(issueText("zh", { code: "can_withdraw", venue: "kraken", detail: "Withdrawal API: Funding", text: "" })).toBe("Key 可以提现（Withdrawal API: Funding）；请把 Withdrawal API 设为“无权限”（No Access）");
    expect(issueText("zh", { code: "key_not_listed", venue: "gate", text: "" })).toBe("Gate 没有列出这个 Key，无法检查它的权限");
    expect(issueText("en", { code: "api_wallet", venue: "hyperliquid", text: "" })).toBe("this is an API wallet; enter the address of the account it trades for");
    expect(issueText("zh", { code: "rejected", detail: "OKX 50111 Invalid OK-ACCESS-KEY", text: "" })).toBe("交易所拒绝了这个 Key（OKX 50111 Invalid OK-ACCESS-KEY）");
    expect(issueText("en", { code: "can_trade", venue: "tastytrade", detail: "read trade", text: "" })).toBe('the key can trade (read trade); create an OAuth application with only the "read" scope, then a new grant');
    expect(issueText("zh", { code: "account_not_listed", venue: "tastytrade", detail: "5WT00001", text: "" })).toBe("tastytrade 没有为这个授权列出这个账户号码（5WT00001）；请填写这个授权能读取的账户号码");
  });

  it("every code reads as Chinese on every venue", () => {
    for (const venue of VENUES) for (const code of CODES) expect(issueText("zh", { code, venue, text: "English" })).toMatch(cjk);
  });

  it("falls back to the server's text for an unknown code or a row stored before codes", () => {
    expect(issueText("zh", { code: "from_the_future", venue: "okx", text: "some new problem" })).toBe("some new problem");
    expect(issueText("zh", { code: "", text: "an old stored problem" })).toBe("an old stored problem");
    expect(problemTexts("zh", { problems: ["plain English from an old server"] })).toEqual(["plain English from an old server"]);
    expect(problemTexts("zh", { problems: ["x"], issues: [binance] })).toEqual(["Key 拥有读取以外的权限（enableFutures）；请关闭这些权限"]);
  });
});

describe("KeyProblems", () => {
  afterEach(() => {
    document.body.innerHTML = "";
  });

  async function render(lang: Lang, check: { problems: string[]; issues?: KeyIssue[] }) {
    const el = document.createElement("div");
    document.body.append(el);
    await act(async () => {
      createRoot(el).render(
        <LangContext.Provider value={{ lang, setLang: () => {} }}>
          <KeyProblems check={check} />
        </LangContext.Provider>,
      );
    });
    return [...el.querySelectorAll("li")].map((li) => li.textContent);
  }

  it("renders the codes in the page's language", async () => {
    const check = { problems: [binance.text], issues: [binance, { code: "can_trade", venue: "coinbase", text: "the key can trade" }] };
    expect(await render("zh", check)).toEqual(["Key 拥有读取以外的权限（enableFutures）；请关闭这些权限", "Key 可以交易；请新建只有“查看”（View）权限的 Key"]);
    expect(await render("en", check)).toEqual([binance.text, 'the key can trade; create a key with only "View"']);
  });

  it("shows old problems as they are, and nothing when there are none", async () => {
    expect(await render("zh", { problems: ["the key can trade futures (enableFutures)"] })).toEqual(["the key can trade futures (enableFutures)"]);
    expect(await render("zh", { problems: [], issues: [] })).toEqual([]);
  });
});
