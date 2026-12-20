// The real server, logged in (the setup project ran first), with no exchange account: every page renders, and
// the settings, plugins, Market and channel flows reach the server and come back.
//
// The release server has no switch to point exchanges or message services at a test address: its egress guard
// refuses loopback and private addresses on purpose (crates/kernel/src/egress.rs). So these tests stop where a real
// exchange or message service would be needed; the one outside call they make goes to the mock on 127.0.0.1
// through the plugin index address, which allows loopback for a local index. The exchange flows run in
// exchange.spec.ts, on a test-only build that sends Bybit to the mock. See docs/testing.md.
import { expect, horizontalOverflow, open, PAGES, settle, test } from "../fixtures";
import { mockRequests, mockUrl } from "./env";

// Refusals (a channel that cannot be reached, a bad index) answer 4xx/5xx; the browser logs those responses.
const HTTP_ERRORS = /Failed to load resource: the server responded with a status of (400|404|409|422|502|503)/;

test.describe("every page renders", () => {
  for (const lang of ["en", "zh"] as const) {
    for (const width of [1300, 390]) {
      test.describe(`${lang} ${width}px`, () => {
        test.use({ lang, viewport: { width, height: 900 }, colorScheme: width > 600 ? "light" : "dark" });
        for (const id of PAGES) {
          test(id, async ({ page }) => {
            await open(page, id);
            // With no account, Live and Trial still render (an empty state or a pointer to Accounts).
            const text = await page.locator("main.page").innerText();
            expect(text.trim().length).toBeGreaterThan(0);
            expect(text).not.toMatch(/\b(undefined|NaN)\b|\[object Object\]/);
            if (lang === "zh") expect(text).toMatch(/[\u4e00-\u9fff]/);
            if (width < 600) {
              const o = await horizontalOverflow(page);
              expect(o.px, `scrolls sideways by ${o.px}px: ${o.culprits.join(", ")}`).toBeLessThanOrEqual(1);
            }
          });
        }
      });
    }
  }
});

test("with no account yet, the sidebar still opens every page", async ({ page }) => {
  await open(page, "accounts");
  for (const [label, hash] of [["Rules", "#rules"], ["Channels", "#channels"], ["Plugins", "#plugins"], ["Live", "#live"]]) {
    await page.locator("nav").getByRole("button", { name: label, exact: true }).click();
    await settle(page);
    // Give the accounts request (re-sent on each page change) time to come back: the page stays.
    await page.waitForTimeout(300);
    await expect(page).toHaveURL(new RegExp(`${hash}$`));
    await expect(page.locator(".nav-item[aria-current='page']")).toHaveText(label);
  }
});

test("adding an account: the form checks its fields before anything is sent", async ({ page }) => {
  const posted: string[] = [];
  page.on("request", (r) => {
    if (r.method() === "POST" && r.url().endsWith("/api/accounts")) posted.push(r.url());
  });
  await open(page, "accounts");
  const form = page.locator("form.add-account");
  await form.getByRole("button", { name: "Add", exact: true }).click();
  expect(await form.getByLabel("Name", { exact: true }).evaluate((el: HTMLInputElement) => el.validity.valueMissing)).toBe(true);
  await form.getByLabel("Name", { exact: true }).fill("Never sent");
  await form.getByRole("button", { name: "Add", exact: true }).click();
  expect(await form.locator("input:invalid").count()).toBeGreaterThan(0);
  // A key would be checked against the exchange: never submitted here.
  expect(posted).toEqual([]);
});

test("rules: edit, save, and the server keeps it", async ({ page }) => {
  await open(page, "rules");
  const form = page.locator("main.page form.stack");
  const num = form.locator("input[type='number']").first();
  const next = String(Number(await num.inputValue()) + 11);
  await num.fill(next);
  const sw = form.locator("input[type='checkbox']").first();
  const wasOn = await sw.isChecked();
  await sw.setChecked(!wasOn);
  await form.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.locator("main.page")).toContainText("Saved");
  await page.reload();
  await settle(page);
  await expect(form.locator("input[type='number']").first()).toHaveValue(next);
  await expect(form.locator("input[type='checkbox']").first()).toBeChecked({ checked: !wasOn });
});

test("plugins: turn one off and on, and read its permissions", async ({ page }) => {
  await open(page, "plugins");
  const sw = page.getByRole("checkbox", { name: "Turn iPhone Health on or off" });
  await expect(sw).toBeChecked();
  await sw.click();
  await expect(sw).not.toBeChecked();
  await expect(sw).toBeEnabled();
  // The server keeps it off over a reload.
  await page.reload();
  await settle(page);
  await expect(sw).not.toBeChecked();
  await sw.click();
  await expect(sw).toBeChecked();
  await page.getByRole("button", { name: /Details of Discord/ }).click();
  await expect(page.locator("main.page")).toContainText("discord.com");
});

test.describe("Market", () => {
  test.use({ allowConsole: [HTTP_ERRORS] });

  test("the official marketplace: not public yet", async ({ page }) => {
    await open(page, "plugins");
    await page.getByRole("tab", { name: "Market" }).click();
    // A calm note, not an error with a retry button.
    const note = page.locator(".plg-market-notpublic");
    await expect(note).toContainText("The plugin marketplace is not open yet", { timeout: 30_000 });
    await expect(note).toContainText("The SealPilot plugin marketplace is not public yet.");
    await expect(page.locator("main.page .sp-error-state")).toHaveCount(0);
  });

  test("another index address is fetched from there (a local mock)", async ({ page }) => {
    await open(page, "plugins");
    await page.getByRole("tab", { name: "Market" }).click();
    await page.getByText("Market and signing keys", { exact: true }).click();
    const url = page.getByLabel("Index address");
    await url.fill(`${mockUrl()}/market/`);
    await page.locator("form.plg-index-form").getByRole("button", { name: "Save" }).click();
    await expect.poll(async () => (await mockRequests()).some((r) => r.method === "GET" && r.url.startsWith("/market/index.json")), { timeout: 20_000 }).toBe(true);
    // The mock answers 404: the tab says the index could not be fetched (not the "not public" note).
    await expect(page.locator("main.page")).toContainText("The market index didn't load");
    await expect(page.locator("main.page")).toContainText("404");
    await expect(page.locator("main.page")).not.toContainText("The SealPilot plugin marketplace is not public yet.");
    // Back to the official one: clearing the field turns the market off.
    await url.fill("");
    await page.locator("form.plg-index-form").getByRole("button", { name: "Save" }).click();
  });
});

test.describe("Channels", () => {
  test.use({ allowConsole: [HTTP_ERRORS] });

  test("a channel is tested before it is saved; a loopback SMTP server is refused", async ({ page }) => {
    const before = (await mockRequests()).length;
    await open(page, "channels");
    await page.getByRole("listitem").filter({ hasText: "Email" }).click();
    const panel = page.locator(".ch-panel");
    await expect(panel).toBeVisible();
    await panel.getByRole("radio").filter({ hasText: /SMTP|own/i }).first().click();
    const port = new URL(mockUrl()).port;
    const fill = async (name: RegExp, v: string) => {
      const f = panel.getByLabel(name);
      if (await f.count()) await f.first().fill(v);
    };
    await fill(/SMTP (server|host)/i, "127.0.0.1");
    await fill(/Port/i, port);
    await fill(/User/i, "e2e@example.com");
    await fill(/Password/i, "e2e-password");
    await fill(/^From/i, "e2e@example.com");
    await fill(/^To/i, "e2e@example.com");
    for (const f of await panel.locator("input:invalid").all()) await f.fill("e2e@example.com");
    await panel.getByRole("button", { name: "Send a test and save" }).click();
    // The test message cannot go to a loopback address: an error in the panel, and nothing saved.
    await expect(panel.getByRole("alert")).toBeVisible({ timeout: 30_000 });
    await expect(page.locator("main.page li.ch-row")).toHaveCount(0);
    expect((await mockRequests()).length).toBe(before);
  });
});

test.describe("AI settings", () => {
  test.use({ allowConsole: [HTTP_ERRORS] });

  test("a model address that is not public https is refused before any key is sent", async ({ page }) => {
    const before = (await mockRequests()).length;
    await open(page, "ai");
    await page.getByRole("tab", { name: "Settings" }).click();
    const form = page.locator("form.ai-connect");
    await expect(form).toBeVisible();
    await form.locator("label.ai-provider", { hasText: "Other / custom" }).click();
    const url = form.getByLabel("API address");
    await url.fill(`${mockUrl()}/v1`);
    await url.blur();
    await expect(url).toHaveAttribute("aria-invalid", "true");
    await form.getByLabel("API key").fill("sk-e2e-not-a-real-key");
    await form.getByRole("button", { name: "Test and save" }).click();
    await expect(url).toHaveAttribute("aria-invalid", "true");
    await page.waitForTimeout(500);
    // Neither the address nor the key left the server.
    expect((await mockRequests()).length).toBe(before);
  });
});
