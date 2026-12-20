import { describe, expect, it } from "vitest";
import { apiCacheKey, isShellPath, neverCached, policyFor } from "./cacheRules";

const O = "https://app.example";
const p = (path: string, method = "GET", mode?: string) => policyFor(new URL(path, O), method, O, mode);

describe("cache rules", () => {
  it("never caches sign-in, session, keys, push, channels, AI or kernel endpoints", () => {
    for (const path of [
      "/api/session",
      "/api/login",
      "/api/logout",
      "/api/setup",
      "/api/push",
      "/api/push/key",
      "/api/push/3/test",
      "/api/channels",
      "/api/channels/2",
      "/api/kernel/llm",
      "/api/kernel/plugins",
      "/api/ai/settings",
      "/api/health/token",
      "/api/accounts/3/key",
      "/api/accounts/3/keys",
      "/api/p/notify.webpush/rpc/vapid",
      "/api/p/x/secret",
      "/api/settings/token?x=1",
      "/api/something/password",
      "/mcp",
      "/mcp/abc",
      "/hook/health/abc",
      "/plugins/journal.notes/client.js",
      "/sw.js",
      "/version.json",
    ]) {
      expect(neverCached(path), path).toBe(true);
      expect(p(path), path).toBe("network");
    }
  });

  it("keeps the Live, Dashboard and Trades reads for the offline view", () => {
    expect(p("/api/live")).toBe("api-fallback");
    expect(p("/api/alerts")).toBe("api-fallback");
    expect(p("/api/dashboard?account=1&range=all")).toBe("api-fallback");
    expect(p("/api/trips?account=0")).toBe("api-fallback");
    expect(p("/api/trade/fills?account=1&key=x")).toBe("api-fallback");
    expect(p("/api/accounts")).toBe("api-fallback");
  });

  it("does not keep other API calls, writes or other origins", () => {
    expect(p("/api/settings/rules")).toBe("network");
    expect(p("/api/accounts/3/history-jobs")).toBe("network");
    expect(p("/api/candles?inst=BTC")).toBe("network");
    expect(p("/api/live", "POST")).toBe("network");
    expect(p("/api/trips", "PUT")).toBe("network");
    expect(p("/assets/index-abc.js", "POST")).toBe("network");
    expect(policyFor(new URL("https://cdn.example/assets/x.js"), "GET", O)).toBe("network");
    expect(policyFor(new URL("https://evil.example/api/live"), "GET", O)).toBe("network");
  });

  it("serves the app shell from the cache and page loads network-first", () => {
    expect(p("/assets/index-abc123.js")).toBe("shell");
    expect(p("/assets/archivo-latin-wdth.woff2")).toBe("shell");
    expect(p("/icon-192.png")).toBe("shell");
    expect(p("/icons/shortcut-live.png")).toBe("shell");
    expect(p("/site.webmanifest")).toBe("shell");
    expect(p("/exchanges/okx.svg")).toBe("shell");
    expect(p("/", "GET", "navigate")).toBe("navigate");
    expect(p("/anything", "GET", "navigate")).toBe("navigate");
    // Launch images and store screenshots are big and rarely used: fetched as usual.
    expect(p("/splash/1170x2532-light.png")).toBe("network");
    expect(p("/screenshots/live-narrow.png")).toBe("network");
    expect(isShellPath("/licenses/archivo-OFL.txt")).toBe(false);
  });

  it("navigations to never-cached paths stay on the network", () => {
    expect(p("/mcp", "GET", "navigate")).toBe("network");
    expect(p("/api/session", "GET", "navigate")).toBe("network");
  });

  it("keys API reads by path and query only", () => {
    expect(apiCacheKey(new URL("/api/trips?account=1", O))).toBe("/api/trips?account=1");
  });
});
