import { describe, expect, it } from "vitest";
import { BOOTSTRAP, BOOTSTRAP_SHA256, buildSrcdoc, SANDBOX_CSP, SANDBOX_FLAGS } from "./srcdoc";

describe("sandbox document", () => {
  it("BOOTSTRAP_SHA256 is the hash of BOOTSTRAP", async () => {
    const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(BOOTSTRAP));
    const b64 = btoa(String.fromCharCode(...new Uint8Array(digest)));
    expect(BOOTSTRAP_SHA256).toBe(`sha256-${b64}`);
  });

  it("has the strict CSP", () => {
    for (const d of [
      "default-src 'none'",
      "script-src 'unsafe-inline' blob:",
      "style-src 'unsafe-inline'",
      "img-src data: blob:",
      "connect-src 'none'",
      "font-src data:",
      "form-action 'none'",
      "base-uri 'none'",
    ])
      expect(SANDBOX_CSP).toContain(d);
    expect(SANDBOX_FLAGS).toBe("allow-scripts");
  });

  it("puts the CSP before any script and the bootstrap inline, verbatim", () => {
    const html = buildSrcdoc();
    expect(html.indexOf('http-equiv="Content-Security-Policy"')).toBeGreaterThan(0);
    expect(html.indexOf('http-equiv="Content-Security-Policy"')).toBeLessThan(html.indexOf("<script>"));
    expect(html).toContain(`<script>${BOOTSTRAP}</script>`);
    expect(html).not.toContain("allow-same-origin");
  });
});
