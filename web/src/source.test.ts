import { describe, expect, it } from "vitest";
import { DEFAULT_SOURCE_URL, safeSourceUrl } from "./source";

describe("safeSourceUrl", () => {
  it("keeps an http(s) address", () => {
    expect(safeSourceUrl("https://git.example.com/me/sealpilot")).toBe("https://git.example.com/me/sealpilot");
    expect(safeSourceUrl("http://10.0.0.2/src.tar.gz")).toBe("http://10.0.0.2/src.tar.gz");
  });
  it("falls back to the upstream repository", () => {
    for (const bad of [undefined, null, "", "javascript:alert(1)", "ftp://x", "https://a b", 42, "https://" + "a".repeat(600)]) {
      expect(safeSourceUrl(bad)).toBe(DEFAULT_SOURCE_URL);
    }
  });
});
