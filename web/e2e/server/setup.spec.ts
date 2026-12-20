// First run against the real server: the setup form (wrong token, short password, then the real one), the empty
// app, logging out and in again. Leaves the logged-in session for the other server tests.
import { expect, test } from "../fixtures";
import { STATE } from "../server.config";
import { PASSWORD, setupToken } from "./env";

// A refused setup or login answers 4xx; the browser logs those responses as console errors.
test.use({ allowConsole: [/Failed to load resource: the server responded with a status of (400|401|403|429)/] });

test("first-run setup, logout and login", async ({ page }) => {
  await page.goto("/");
  const form = page.locator("main.gate form");
  await expect(form.getByRole("heading", { name: "Create the admin password" })).toBeVisible();
  const token = form.getByLabel(/Setup token/);
  const password = form.getByLabel("Password");
  const create = form.getByRole("button", { name: "Create" });

  // Required fields are checked by the browser first.
  await create.click();
  expect(await token.evaluate((el: HTMLInputElement) => el.validity.valueMissing)).toBe(true);

  await token.fill("not-the-token");
  await password.fill(PASSWORD);
  await create.click();
  await expect(form.locator(".error")).toBeVisible();
  const wrongToken = await form.locator(".error").innerText();

  await token.fill(setupToken());
  await password.fill("short");
  await create.click();
  await expect(form.locator(".error")).not.toHaveText(wrongToken);
  await expect(form.locator(".error")).toBeVisible();

  await password.fill(PASSWORD);
  await create.click();
  // In: with no account yet the app opens the Accounts page with the add form.
  await expect(page.locator("main.page")).toBeVisible();
  await expect(page.locator(".nav-item[aria-current='page']")).toHaveText("Accounts");
  await expect(page.locator("form.add-account")).toBeVisible();

  await page.getByRole("button", { name: "Log out" }).click();
  const login = page.locator("main.gate form");
  await expect(login.getByRole("heading", { name: "Log in" })).toBeVisible();
  await login.getByLabel("Password").fill("wrong password here");
  await login.getByRole("button", { name: "Log in" }).click();
  await expect(login.locator(".error")).toBeVisible();
  await login.getByLabel("Password").fill(PASSWORD);
  await login.getByRole("button", { name: "Log in" }).click();
  await expect(page.locator("main.page")).toBeVisible();

  // A reload keeps the session (the cookie).
  await page.reload();
  await expect(page.locator("main.page")).toBeVisible();
  await page.context().storageState({ path: STATE });
});
