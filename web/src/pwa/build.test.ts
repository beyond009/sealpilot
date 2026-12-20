// @vitest-environment node
// The build step: the worker bundles with the build id and precache list written in, and the id follows the files.
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import { bundleServiceWorker, shellManifest } from "../../pwa-plugin";

const dir = mkdtempSync(join(tmpdir(), "sp-pwa-"));
afterAll(() => rmSync(dir, { recursive: true, force: true }));

describe("service worker build", () => {
  it("precaches the shell only, and the build id changes with the files", () => {
    mkdirSync(join(dir, "assets"));
    mkdirSync(join(dir, "plugins/x"), { recursive: true });
    mkdirSync(join(dir, "splash"));
    writeFileSync(join(dir, "index.html"), "<html>1</html>");
    writeFileSync(join(dir, "assets/index-a.js"), "a");
    writeFileSync(join(dir, "assets/index-a.js.map"), "{}");
    writeFileSync(join(dir, "plugins/x/client.js"), "p");
    writeFileSync(join(dir, "splash/1x1-light.png"), "s");
    writeFileSync(join(dir, "site.webmanifest"), "{}");
    const a = shellManifest(dir);
    expect(a.precache).toEqual(["/assets/index-a.js", "/index.html", "/site.webmanifest"]);
    expect(a.buildId).toMatch(/^[0-9a-f]{12}$/);
    expect(shellManifest(dir).buildId).toBe(a.buildId);
    writeFileSync(join(dir, "index.html"), "<html>2</html>");
    expect(shellManifest(dir).buildId).not.toBe(a.buildId);
  });

  it("writes the build id and precache list into the worker", async () => {
    const js = await bundleServiceWorker("abc123def456", ["/index.html", "/assets/x.js"]);
    expect(js).toContain("abc123def456");
    expect(js).toContain('"/assets/x.js"');
    expect(js).not.toContain("__BUILD_ID__");
    expect(js).not.toContain("__PRECACHE__");
    // No imports left: a worker script is one file.
    expect(js).not.toMatch(/\bimport\s*[{(*]/);
  });
});
