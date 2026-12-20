// @vitest-environment node
// The web app manifest is what makes the app installable: checked against what Chrome and Safari need, and every
// file it names exists with the size it claims.
import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { SPLASH_SCREENS, THEME, splashFile, splashLinks } from "./splash";

const pub = (p: string) => fileURLToPath(new URL(`../../public${p}`, import.meta.url));
const m = JSON.parse(readFileSync(pub("/site.webmanifest"), "utf8"));

function pngSize(path: string): [number, number] {
  const b = readFileSync(path);
  expect(b.subarray(1, 4).toString()).toBe("PNG");
  return [b.readUInt32BE(16), b.readUInt32BE(20)];
}

describe("web app manifest", () => {
  it("has what installability needs", () => {
    expect(m.name).toBe("SealPilot");
    expect(m.short_name.length).toBeLessThanOrEqual(12);
    expect(m.display).toBe("standalone");
    expect(m.id).toBe("/");
    expect(m.scope).toBe("/");
    expect(m.start_url.startsWith("/")).toBe(true);
    expect(m.theme_color).toBe(THEME.light);
    expect(m.background_color).toBe(THEME.light);
    expect(m.user_preferences.color_scheme.dark.theme_color).toBe(THEME.dark);
    expect(m.prefer_related_applications).toBe(false);
  });

  it("names icons that exist at their stated sizes, including 192, 512 and a maskable one", () => {
    const pngs = m.icons.filter((i: { type: string }) => i.type === "image/png");
    for (const i of pngs) {
      const [w, h] = pngSize(pub(i.src));
      expect(`${w}x${h}`, i.src).toBe(i.sizes);
    }
    expect(pngs.some((i: { sizes: string }) => i.sizes === "192x192")).toBe(true);
    expect(pngs.some((i: { sizes: string; purpose: string }) => i.sizes === "512x512" && i.purpose === "any")).toBe(true);
    expect(pngs.some((i: { purpose: string }) => i.purpose === "maskable")).toBe(true);
    expect(pngSize(pub("/apple-touch-icon.png"))).toEqual([180, 180]);
  });

  it("has shortcuts to Live, Trades and AI inside its scope, with 96px icons", () => {
    expect(m.shortcuts.map((s: { url: string }) => s.url)).toEqual(["/#live", "/#trades", "/#ai"]);
    for (const s of m.shortcuts) {
      expect(s.name).toBeTruthy();
      for (const i of s.icons) expect(pngSize(pub(i.src))).toEqual([96, 96]);
    }
  });

  it("has narrow and wide screenshots that exist at their stated sizes", () => {
    expect(m.screenshots.some((s: { form_factor: string }) => s.form_factor === "narrow")).toBe(true);
    expect(m.screenshots.some((s: { form_factor: string }) => s.form_factor === "wide")).toBe(true);
    for (const s of m.screenshots) {
      const [w, h] = pngSize(pub(s.src));
      expect(`${w}x${h}`, s.src).toBe(s.sizes);
      expect(s.label).toBeTruthy();
    }
  });

  it("is linked from index.html with iOS tags, both theme colours and every launch image", () => {
    const html = readFileSync(fileURLToPath(new URL("../../index.html", import.meta.url)), "utf8");
    expect(html).toContain('<link rel="manifest" href="/site.webmanifest" />');
    expect(html).toContain('name="apple-mobile-web-app-capable" content="yes"');
    expect(html).toContain("viewport-fit=cover");
    expect(html).toContain(`media="(prefers-color-scheme: light)" content="${THEME.light}"`);
    expect(html).toContain(`media="(prefers-color-scheme: dark)" content="${THEME.dark}"`);
    expect(html).toContain("<!-- pwa:splash -->");
    const links = splashLinks();
    for (const [w, h, dpr] of SPLASH_SCREENS) {
      for (const s of ["light", "dark"] as const) {
        const f = splashFile(w, h, dpr, s);
        expect(links).toContain(f);
        expect(existsSync(pub(f)), f).toBe(true);
        expect(pngSize(pub(f))).toEqual([w * dpr, h * dpr]);
      }
    }
  });
});
