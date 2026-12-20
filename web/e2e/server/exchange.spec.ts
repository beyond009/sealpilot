// Exchange flows against the mock Bybit account (bybit-mock.ts): the key check refusing a key that can trade and
// accepting a read-only one, the first history sync, and the live monitor alerting on a position without a stop.
// Runs after the "server" project (those tests need the server without any account) and in order: each test
// builds on the account the previous one added.
import { expect, open, settle, test } from "../fixtures";
import { UNSAFE_KEY } from "./bybit-mock";
import { mockRequests } from "./env";

// The refused key answers 400; the browser logs it.
const REFUSED = /Failed to load resource: the server responded with a status of 400/;

test.describe.configure({ mode: "serial" });

async function addBybit(page: import("@playwright/test").Page, name: string, key: string) {
  await open(page, "accounts");
  const form = page.locator("form.add-account");
  await form.getByRole("radio", { name: "Bybit" }).click();
  await form.getByLabel("Name", { exact: true }).fill(name);
  await form.getByLabel("API key", { exact: true }).fill(key);
  await form.getByLabel("Secret", { exact: true }).fill("e2e-secret-never-shown");
  await form.getByRole("button", { name: "Add", exact: true }).click();
  return form;
}

test.describe("exchange flows (mock Bybit)", () => {
  test.use({ allowConsole: [REFUSED] });

  test("a key that can trade is refused, with the reason and Bybit's advice", async ({ page }) => {
    const form = await addBybit(page, "E2E unsafe", UNSAFE_KEY);
    await expect(form).toContainText("Only read-only keys are accepted: the key is not read-only");
    await expect(form).toContainText('create a key with "Read-Only" selected');
    // The key was checked on the mock (signed with it), and no account was kept.
    const seen = await mockRequests();
    if (!seen.some((r) => r.url.startsWith("/v5/user/query-api"))) {
      throw new Error("the server never called the mock exchange: build it with `cargo build -p sealpilot --features e2e-mock`");
    }
    expect(seen.some((r) => r.url.startsWith("/v5/user/query-api") && r.key === UNSAFE_KEY)).toBe(true);
    await page.reload();
    await settle(page);
    await expect(page.locator("main.page")).not.toContainText("E2E unsafe");
  });

  test("a read-only key is added and its key check is fine", async ({ page }) => {
    await addBybit(page, "E2E Bybit", "e2e-read-only-key");
    await expect(page.getByText("Account added")).toBeVisible();
    const card = page.locator("main.page li.acct-card").filter({ hasText: "E2E Bybit" });
    await expect(card).toBeVisible();
    await expect(card).toHaveClass(/acct-key-ok/);
    await expect(card).toContainText("Key checked when added");
    const accounts = await (await page.request.get("/api/accounts")).json();
    const a = accounts.find((x: { label: string }) => x.label === "E2E Bybit");
    expect(a).toMatchObject({ exchange: "bybit", account_kind: "bybit" });
    // The secret never comes back.
    expect(JSON.stringify(accounts)).not.toContain("e2e-secret-never-shown");
  });

  test("the first sync brings the fills and the closed trade", async ({ page }) => {
    // The sync starts when the account is added; wait for the closed ETH trade it builds.
    await expect
      .poll(
        async () => {
          const r = await page.request.get("/api/trips");
          return r.ok() ? JSON.stringify(await r.json()) : "";
        },
        { timeout: 60_000, intervals: [1000] },
      )
      .toContain("ETHUSDT");
    const seen = await mockRequests();
    expect(seen.filter((r) => r.url.startsWith("/v5/account/transaction-log")).length).toBeGreaterThan(0);
    await open(page, "trades");
    await expect(page.locator("main.page")).toContainText("ETH");
  });

  test("the open position shows on Live with a no-stop alert", async ({ page }) => {
    // The server project's rules test flips the first rule, which is this one: make sure it is on.
    await open(page, "rules");
    const rule = page.locator("main.page form.stack").getByLabel("No stop after opening");
    if (!(await rule.isChecked())) {
      await rule.check();
      await page.locator("main.page form.stack").getByRole("button", { name: "Save", exact: true }).click();
      await expect(page.locator("main.page")).toContainText("Saved");
    }
    await expect
      .poll(
        async () => {
          await open(page, "live");
          return page.locator("main.page").innerText();
        },
        { timeout: 90_000, intervals: [3000] },
      )
      .toMatch(/BTC[\s\S]*No stop/);
    const alerts = await (await page.request.get("/api/alerts")).json();
    expect(JSON.stringify(alerts)).toContain("no_stop");
  });
});
