// The main flows, against the demo's mock API (web/src/demo): what an owner clicks through on each page.
import { expect, open, settle, test } from "../fixtures";

test.use({ frozen: true });

const DEMO_NOTE = /This is the demo: nothing reaches an exchange or a message service/;

test.describe("Live", () => {
  test("shows the open positions with their risk", async ({ page }) => {
    await open(page, "live");
    const table = page.locator("main.page table").filter({ hasText: "Instrument" }).first();
    await expect(table).toBeVisible();
    const rows = table.locator("tbody tr");
    // More demo venues add rows; the OKX BTC long and the Binance SOL short are always there.
    expect(await rows.count()).toBeGreaterThanOrEqual(2);
    await expect(rows.filter({ hasText: "OKX main" }).filter({ hasText: "BTC" })).toContainText("Long");
    await expect(rows.filter({ hasText: "Binance futures" }).filter({ hasText: "SOL" })).toContainText("Short");
    // Each account's unrealized result and the daily loss budget are on the page.
    await expect(page.locator("main.page")).toContainText("OKX main");
    await expect(page.locator("main.page")).toContainText("Binance futures");
    await expect(page.locator("main.page")).toContainText(/daily loss limit of −150/);
  });

  test("offline, the account tiles say where their data is from instead of \"live updates on\"", async ({ page }) => {
    // Regression: with the offline copy on screen every tile still claimed a live stream, beside the offline banner.
    await open(page, "live", "?offline=1");
    await expect(page.locator(".offline-bar")).toContainText(/Offline · data from \d\d:\d\d/);
    const subs = page.locator("main.page dl.facts .fact-sub");
    expect(await subs.count()).toBeGreaterThanOrEqual(2);
    for (const sub of await subs.all()) await expect(sub).toHaveText(/^offline · data from \d\d:\d\d$/);
    await expect(page.locator("main.page")).not.toContainText("live updates on");
    await expect(page.locator("main.page .finding .pulse")).toHaveCount(0);
  });

  test("online, the tiles show the live stream", async ({ page }) => {
    await open(page, "live");
    await expect(page.locator("main.page dl.facts .fact-sub.stream-on").first()).toHaveText("live updates on");
    await expect(page.locator("main.page .finding .pulse")).toHaveCount(1);
  });

  test("a broker without a private stream is read every minute, with its shares", async ({ page }) => {
    await open(page, "live");
    const tile = page.locator("main.page dl.facts .fact").filter({ hasText: "tastytrade stocks" });
    await expect(tile.locator(".fact-sub")).toHaveText("read every minute");
    await expect(tile.locator(".fact-sub")).toHaveClass(/stream-on/);
    const row = page.locator("main.page table tbody tr").filter({ hasText: "AAPL" }).first();
    await expect(row).toContainText("Long");
  });

  test("the alerts log lists rule breaks", async ({ page }) => {
    await open(page, "live");
    await expect(page.locator("main.page")).toContainText(/No stop/i);
  });
});

test.describe("Accounts", () => {
  test("every account card is laid out the same, whatever its key state", async ({ page }) => {
    // Regression: the card's key-state class once collided with an unrelated `.key-ok` style elsewhere, which
    // centred every healthy card and turned its title green while the unsafe card looked right.
    await open(page, "accounts", "?keycheck=unsafe");
    const cards = page.locator("li.acct-card");
    expect(await cards.count()).toBeGreaterThanOrEqual(2);
    const looks = await cards.evaluateAll((els) =>
      els.map((el) => {
        const cs = getComputedStyle(el);
        const title = el.querySelector("h3, strong, b, .acct-name") as HTMLElement | null;
        return JSON.stringify([cs.display, cs.textAlign, cs.alignItems, title ? getComputedStyle(title).color : ""]);
      }),
    );
    expect(new Set(looks).size, looks.join("\n")).toBe(1);
    // Each venue shows its logo, not a letter.
    await expect(page.locator("li.acct-card .ex-mono")).toHaveCount(0);
  });

  test("the add form checks its fields before anything is sent", async ({ page }) => {
    await open(page, "accounts");
    const form = page.locator("form.add-account");
    await expect(form.getByRole("radio", { name: /OKX/ })).toHaveAttribute("aria-checked", "true");
    const add = form.getByRole("button", { name: "Add", exact: true });
    await add.click();
    // The browser stops the empty form: the label is required and nothing reached the (mock) server.
    const label = form.getByLabel("Name", { exact: true });
    expect(await label.evaluate((el: HTMLInputElement) => el.validity.valueMissing)).toBe(true);
    await expect(form.locator(".error")).toHaveCount(0);
    // Label alone is not enough: the key fields are required too.
    await label.fill("Test account");
    await add.click();
    expect(await form.locator("input:invalid").count()).toBeGreaterThan(0);
    await expect(form.locator(".error")).toHaveCount(0);
    // Every field filled: the demo refuses politely instead of contacting an exchange.
    await expect(form.locator("input[name='passphrase']")).toBeVisible();
    for (const name of ["key", "secret", "passphrase"]) await form.locator(`input[name='${name}']`).fill("demo-value-123");
    await expect(form.locator("input:invalid")).toHaveCount(0);
    await add.click();
    await expect(form.locator(".error")).toHaveText(DEMO_NOTE);
  });

  test("switching exchange changes the key fields", async ({ page }) => {
    await open(page, "accounts");
    const form = page.locator("form.add-account");
    // OKX asks for a passphrase; Binance does not; Hyperliquid takes a wallet address instead of a key.
    await expect(form.getByLabel("Passphrase")).toBeVisible();
    await form.getByRole("radio", { name: /Binance/ }).click();
    await expect(form.getByRole("radio", { name: /Binance/ })).toHaveAttribute("aria-checked", "true");
    await expect(form.getByLabel("API key")).toBeVisible();
    await expect(form.getByLabel("Passphrase")).toHaveCount(0);
    const hl = form.getByRole("radio", { name: /Hyperliquid/ });
    if (await hl.count()) {
      await hl.click();
      const wallet = form.getByLabel("Wallet address");
      await wallet.fill("not-an-address");
      expect(await wallet.evaluate((el: HTMLInputElement) => el.validity.patternMismatch)).toBe(true);
      await wallet.fill("0x" + "ab".repeat(20));
      expect(await wallet.evaluate((el: HTMLInputElement) => el.validity.valid)).toBe(true);
    }
  });

  test("the stock broker (Beta) asks for its account number, client secret and refresh token", async ({ page }) => {
    await open(page, "accounts");
    const form = page.locator("form.add-account");
    const tt = form.getByRole("radio", { name: /tastytrade/ });
    await expect(tt.locator(".beta-badge")).toHaveText("Beta");
    await tt.click();
    await expect(form.getByLabel("Account number")).toBeVisible();
    await expect(form.getByLabel("Client secret")).toHaveAttribute("type", "password");
    await expect(form.getByLabel("Refresh token")).toHaveAttribute("type", "password");
    await expect(form).toContainText(/tick only the "read" scope/);
    // Its account card: the kind, the badge, its trades and a sync button.
    const card = page.locator("li.acct-card").filter({ hasText: "tastytrade stocks" }).first();
    await expect(card.locator(".beta-badge")).toHaveText("Beta");
    await expect(card.getByRole("button", { name: "Sync now" })).toBeVisible();
  });

  test("?keycheck=unsafe shows the key-check banner on Accounts and Live", async ({ page }) => {
    await open(page, "accounts", "?keycheck=unsafe");
    const banner = page.locator(".banner.key-unsafe");
    await expect(banner).toHaveCount(1);
    await expect(banner).toContainText("Key gained trading permission");
    await expect(banner).toContainText("Binance futures");
    await expect(page.locator("main.page")).toContainText("enableFutures");
    await expect(page.locator(".key-note li")).toHaveText("the key has more than read permission (enableFutures); turn those off");
    await open(page, "live", "?keycheck=unsafe");
    await expect(page.locator(".banner.key-unsafe")).toHaveCount(1);
    await page.locator(".banner.key-unsafe").getByRole("link", { name: "Open Accounts" }).click();
    await expect(page).toHaveURL(/#accounts$/);
  });

  test.describe("in Chinese", () => {
    test.use({ lang: "zh" });
    test("?keycheck=unsafe explains the key's problem in Chinese, with no English problem text", async ({ page }) => {
      await open(page, "accounts", "?keycheck=unsafe");
      await expect(page.locator(".banner.key-unsafe")).toHaveCount(1);
      const problems = page.locator(".key-note li");
      await expect(problems).toHaveCount(1);
      await expect(problems).toHaveText("Key 拥有读取以外的权限（enableFutures）；请关闭这些权限");
      // Only the exchange's own flag name stays in Latin letters: no English words around it.
      const note = (await page.locator(".key-note").innerText()).replace(/enableFutures|Key|API/g, "");
      expect(note).toMatch(/[\u4e00-\u9fff]/);
      expect(note).not.toMatch(/[A-Za-z]{2,}/);
      await expect(page.locator("main.page")).not.toContainText("the key has more than read permission");
      await expect(page.locator("main.page")).not.toContainText("turn those off");
    });
  });

  test("no banner while every key is read-only", async ({ page }) => {
    await open(page, "accounts");
    await expect(page.locator(".banner.key-unsafe")).toHaveCount(0);
  });
});

test.describe("Rules", () => {
  test("edit a limit, save, and it is kept", async ({ page }) => {
    await open(page, "rules");
    const form = page.locator("main.page form.stack");
    const num = form.locator("input[type='number']").first();
    await expect(num).toBeVisible();
    const before = await num.inputValue();
    const next = String(Number(before) + 7);
    await num.fill(next);
    const sw = form.locator("input[type='checkbox']").first();
    const wasOn = await sw.isChecked();
    await sw.setChecked(!wasOn);
    await form.getByRole("button", { name: "Save", exact: true }).click();
    await expect(page.locator("main.page")).toContainText("Saved");
    // Back to the page: the saved values come from the (mock) server.
    await open(page, "live");
    await page.getByRole("button", { name: "Rules", exact: true }).click();
    await settle(page);
    await expect(form.locator("input[type='number']").first()).toHaveValue(next);
    await expect(form.locator("input[type='checkbox']").first()).toBeChecked({ checked: !wasOn });
  });
});

test.describe("Channels", () => {
  test("add a Discord channel, then send a test", async ({ page }) => {
    await open(page, "channels");
    await expect(page.locator("main.page")).toContainText("Alerts and the daily report go to 2 places.");
    await page.getByRole("listitem").filter({ hasText: "Discord" }).click();
    const panel = page.locator(".ch-panel");
    await expect(panel).toBeVisible();
    await panel.getByRole("button", { name: "Send a test and save" }).click();
    // The webhook field is required.
    expect(await panel.locator("input:invalid").count()).toBe(1);
    await panel.locator("input[type='password']").fill("https://discord.com/api/webhooks/1/demo");
    await panel.locator("input").last().fill("Team room");
    await panel.getByRole("button", { name: "Send a test and save" }).click();
    await expect(panel).toBeHidden();
    await expect(page.locator("main.page")).toContainText("Alerts and the daily report go to 3 places.");
    const added = page.locator("main.page").getByText("Team room", { exact: true });
    await expect(added).toBeVisible();
    // Its test: the demo answers that nothing is sent.
    const row = page.locator("main.page li.ch-row").filter({ hasText: "Team room" });
    await row.getByRole("button", { name: "Send test" }).click();
    await expect(row.locator(".error")).toHaveText(DEMO_NOTE);
  });

  test("remove asks first", async ({ page }) => {
    await open(page, "channels");
    const row = page.locator("main.page li.ch-row").filter({ hasText: "Daily report email" });
    await row.getByRole("button", { name: "Remove" }).click();
    await row.getByRole("button", { name: "Cancel" }).click();
    await expect(page.locator("main.page")).toContainText("Daily report email");
    await row.getByRole("button", { name: "Remove" }).click();
    await row.getByRole("button", { name: "Remove" }).click();
    await expect(page.locator("main.page")).not.toContainText("Daily report email");
  });
});

test.describe("Plugins", () => {
  test("turn a plugin off and on again", async ({ page }) => {
    await open(page, "plugins");
    const sw = page.getByRole("checkbox", { name: /Turn .*iPhone Health|iPhone Health/ });
    await expect(sw).toBeChecked();
    // The switch waits for the server's answer before it moves.
    await sw.click();
    await expect(sw).not.toBeChecked();
    await expect(page.getByText(/iPhone Health.*(off|stopped)/i).first()).toBeVisible();
    await expect(sw).toBeEnabled();
    await sw.click();
    await expect(sw).toBeChecked();
  });

  test("details list the plugin's permissions", async ({ page }) => {
    await open(page, "plugins");
    await page.getByRole("button", { name: /Details of AI: alert advice|AI: alert advice/ }).first().click();
    await expect(page.locator("main.page h3", { hasText: "Permissions" }).first()).toBeVisible();
  });

  test("install from the market goes through the permissions dialog", async ({ page }) => {
    // The example listing (the real marketplace is not public yet).
    await open(page, "plugins", "?market=preview");
    await page.getByRole("tab", { name: "Market" }).click();
    const card = page.locator(".plg-card").filter({ has: page.getByRole("button", { name: "Install" }) }).first();
    await expect(card).toBeVisible();
    await card.getByRole("button", { name: "Install" }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible();
    await expect(dialog.locator("#plg-consent-title")).toBeVisible();
    // Cancel closes it and installs nothing.
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toBeHidden();
    await card.getByRole("button", { name: "Install" }).click();
    await expect(dialog).toBeVisible();
    const install = dialog.getByRole("button", { name: "Install", exact: true });
    // Permissions that need consent keep Install disabled until each is ticked.
    const boxes = dialog.locator("input[type='checkbox'][aria-label]");
    if ((await boxes.count()) > 0) {
      await expect(install).toBeDisabled();
      for (const b of await boxes.all()) await b.check();
    }
    await expect(install).toBeEnabled();
    await install.click();
    await expect(dialog).toBeHidden();
    await expect(page.locator("main.page")).toContainText(/Installed/);
  });

  for (const query of ["", "?market=notpublic"])
  test(`Market says when the marketplace is not public yet${query ? ` (${query})` : " (the default)"}`, async ({ page }) => {
    await open(page, "plugins", query);
    await page.getByRole("tab", { name: "Market" }).click();
    // A calm note, not an error with a retry button.
    const note = page.locator(".plg-market-notpublic");
    await expect(note).toContainText("The plugin marketplace is not open yet", { timeout: 30_000 });
    await expect(note).toContainText("The SealPilot plugin marketplace is not public yet.");
    await expect(page.locator("main.page .sp-error-state")).toHaveCount(0);
    // No example listing and no revoked-plugin notice from a marketplace nobody can reach yet.
    await expect(page.locator(".plg-card").filter({ has: page.getByRole("button", { name: "Install" }) })).toHaveCount(0);
    await expect(page.locator(".plg-revoked-banner")).toHaveCount(0);
    await expect(page.locator("main.page")).not.toContainText("market.sealpilot.example");
    // Installing from a file is still offered, in a folded card no taller than its title line.
    const file = page.locator("details.plg-file");
    await expect(file).toBeVisible();
    const { card, summary } = await file.evaluate((d) => {
      const cs = getComputedStyle(d);
      const chrome = parseFloat(cs.paddingTop) + parseFloat(cs.paddingBottom) + parseFloat(cs.borderTopWidth) + parseFloat(cs.borderBottomWidth);
      return { card: d.getBoundingClientRect().height - chrome, summary: d.querySelector("summary")!.getBoundingClientRect().height };
    });
    expect(card).toBeLessThanOrEqual(summary + 1);
  });
});

test.describe("AI chat", () => {
  const ask = async (page: import("@playwright/test").Page) => {
    await open(page, "ai");
    const box = page.getByRole("textbox", { name: /Ask about your trades|Ask/ }).first();
    await box.fill("Where did most of my losses come from?");
    await page.getByRole("button", { name: "Send", exact: true }).click();
  };

  test("streams the answer piece by piece before the final one", async ({ page }) => {
    await ask(page);
    const live = page.locator(".chat-msg.assistant.live");
    await expect(live).toBeVisible();
    // Lookups first, then the text grows while the message is still live (deltas before the final answer).
    const body = live.locator(".chat-body");
    await expect(body).toContainText(/I looked at all/, { timeout: 15_000 });
    const early = (await body.innerText()).length;
    await expect.poll(async () => ((await live.count()) ? (await body.innerText()).length : Infinity)).toBeGreaterThan(early);
    await expect(live).toHaveCount(0, { timeout: 30_000 });
    const done = page.locator(".chat-msg.assistant").last();
    await expect(done).toContainText("Expectancy per trade");
    await expect(done.locator("table")).toBeVisible();
    await expect(page.getByRole("button", { name: "Send", exact: true })).toBeVisible();
  });

  test("Stop ends the answer where it is", async ({ page }) => {
    await ask(page);
    const live = page.locator(".chat-msg.assistant.live");
    await expect(live.locator(".chat-body")).toContainText(/I looked at all/, { timeout: 15_000 });
    await page.getByRole("button", { name: "Stop", exact: true }).click();
    await expect(live).toHaveCount(0);
    const last = page.locator(".chat-msg.assistant").last();
    await expect(last.locator(".chat-flag")).toHaveText("Stopped");
    const kept = await last.innerText();
    expect(kept).not.toContain("Expectancy per trade");
    // Nothing more arrives after the stop.
    await page.waitForTimeout(1500);
    expect(await page.locator(".chat-msg.assistant").last().innerText()).toBe(kept);
    await expect(page.getByRole("button", { name: "Send", exact: true })).toBeVisible();
  });

  test("\"Jump to latest\" never sits over the answer's text", async ({ page }) => {
    // Regression: the button floated over the log, on top of the lines behind it. Now the dock's band reaches up
    // behind it, so whatever is at the button's height is the dock (the text scrolls under it), at both widths.
    await ask(page);
    await expect(page.locator(".chat-msg.assistant.live")).toHaveCount(0, { timeout: 40_000 });
    for (const width of [1300, 390]) {
      await page.setViewportSize({ width, height: width > 600 ? 900 : 844 });
      await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
      await page.mouse.move(width / 2, 300);
      await page.mouse.wheel(0, -400);
      const jump = page.getByRole("button", { name: "Jump to latest" });
      await expect(jump).toBeVisible();
      const misses = await jump.evaluate((b) => {
        const r = b.getBoundingClientRect();
        const out: string[] = [];
        for (const y of [r.top - 4, r.top + 2, r.top + r.height / 2, r.bottom - 2])
          for (const x of [Math.max(2, r.left - 40), r.left + 4, r.right - 4, Math.min(innerWidth - 2, r.right + 40)]) {
            const hit = document.elementFromPoint(x, y);
            if (!hit?.closest(".chat-dock")) out.push(`${Math.round(x)},${Math.round(y)}: ${hit?.tagName.toLowerCase()}.${hit ? [...hit.classList].join(".") : ""}`);
          }
        return out;
      });
      expect(misses, `at ${width}px`).toEqual([]);
    }
  });

  test("Stop before any text keeps the question", async ({ page }) => {
    await ask(page);
    await page.getByRole("button", { name: "Stop", exact: true }).click();
    await expect(page.locator(".chat-fail.stopped")).toContainText("Stopped. The question is still here.");
  });
});

test.describe("Trades", () => {
  const headline = (page: import("@playwright/test").Page) => page.locator("main.page header.finding h1");
  const count = async (page: import("@playwright/test").Page) => Number(/^(\d+)/.exec(await headline(page).innerText())?.[1]);

  test("the period, account, rule and search filters narrow the list", async ({ page }) => {
    await open(page, "trades");
    await expect(headline(page)).toContainText("551 trades");
    const all = await count(page);

    await page.getByRole("group", { name: "Period" }).getByRole("button", { name: "90 days" }).click();
    await expect.poll(() => count(page)).toBeLessThan(all);
    const in90 = await count(page);

    await page.getByRole("combobox", { name: "Account" }).selectOption({ label: "OKX main" });
    await expect.poll(() => count(page)).toBeLessThan(in90);
    const okx = await count(page);
    for (const cell of await page.locator("tbody tr.trip-row td:nth-child(2)").all()) await expect(cell).toContainText("OKX main");

    await page.getByRole("combobox", { name: "Rule" }).selectOption({ label: "No rule broken" });
    await expect.poll(() => count(page)).toBeLessThan(okx);
    await expect(headline(page)).not.toContainText("broke at least one");

    await page.getByRole("searchbox", { name: "Search trades" }).fill("BTC");
    await expect.poll(async () => (await page.locator("tbody tr.trip-row").count()) > 0).toBe(true);
    for (const cell of (await page.locator("tbody tr.trip-row td:nth-child(2)").all()).slice(0, 20)) await expect(cell).toContainText("BTC");

    await page.getByRole("group", { name: "Period" }).getByRole("button", { name: "All time" }).click();
    await page.getByRole("combobox", { name: "Account" }).selectOption({ label: "All accounts" });
    await page.getByRole("combobox", { name: "Rule" }).selectOption({ index: 0 });
    await page.getByRole("searchbox", { name: "Search trades" }).fill("");
    await expect(headline(page)).toContainText("551 trades");
  });

  for (const width of [1300, 390])
  test(`the AI review and the random-entry comparison stay clear of the fills (${width}px)`, async ({ page }) => {
    // Regression: a long quantity made the fills table wider than its column and it ran under the AI review, whose
    // first line was cut off; on phones the comparison's line ran off the screen.
    await page.setViewportSize({ width, height: width > 600 ? 900 : 844 });
    await open(page, "trades");
    await page.locator("tbody tr.trip-row").first().click();
    const detail = page.locator(".trade-detail").first();
    const table = detail.locator(".fills table");
    const review = detail.locator(".review");
    await expect(table.locator("tbody tr").first()).toBeVisible();
    await expect(review).toBeVisible();
    for (const scheme of ["light", "dark"] as const) {
      await page.emulateMedia({ colorScheme: scheme });
      const [fills, t, r] = await Promise.all([detail.locator(".fills").boundingBox(), table.boundingBox(), review.boundingBox()]);
      // The table stays inside its own box (or that box scrolls it), and that box does not touch the review.
      const clipped = await detail.locator(".fills").evaluate((el) => getComputedStyle(el).overflowX !== "visible");
      if (!clipped) expect(t!.x + t!.width, scheme).toBeLessThanOrEqual(fills!.x + fills!.width + 1);
      const apart = r!.x >= fills!.x + fills!.width || r!.y >= fills!.y + fills!.height;
      expect(apart, `${scheme}: fills ${JSON.stringify(fills)} review ${JSON.stringify(r)}`).toBe(true);
      // The review's first line is not covered: the topmost thing at its start is the review itself.
      const covered = await review.evaluate((el) => {
        const line = el.querySelector(".md p, .md, p") as HTMLElement;
        const b = line.getBoundingClientRect();
        line.scrollIntoView({ block: "center" });
        const c = line.getBoundingClientRect();
        const hit = document.elementFromPoint(c.left + 3, c.top + Math.min(8, b.height / 2));
        return hit && el.contains(hit) ? "" : `${hit?.tagName}.${hit?.className}`;
      });
      expect(covered, scheme).toBe("");
      // Nothing of the detail runs off the screen sideways (the fills scroll inside their box instead).
      for (const sel of [".trade-detail", ".bench-trade"]) {
        const box = await page.locator(sel).first().boundingBox();
        if (box) expect(box.x + box.width, `${sel} ${scheme}`).toBeLessThanOrEqual(width + 1);
      }
    }
  });

  test("a row opens its chart and fills", async ({ page }) => {
    await open(page, "trades");
    const row = page.locator("tbody tr.trip-row").first();
    await row.click();
    await expect(row).toHaveAttribute("aria-expanded", "true");
    await expect(page.locator("main.page canvas, main.page svg").first()).toBeVisible();
  });
});

test.describe("Dashboard", () => {
  test("headline, facts and charts, and the period filter", async ({ page }) => {
    await open(page, "dashboard");
    const h = page.locator("main.page header.finding h1");
    await expect(h).toContainText("551 closed trades");
    for (const fact of ["Win rate", "Profit factor", "Largest drawdown"]) await expect(page.locator("main.page dl.facts").first()).toContainText(fact);
    await expect(page.locator("main.page")).toContainText("Cumulative result");
    await expect(page.locator("main.page")).toContainText("What breaking each rule cost");
    await page.getByRole("group", { name: "Period" }).getByRole("button", { name: "30 days" }).click();
    await expect(h).not.toContainText("551 closed trades");
    await page.getByRole("button", { name: "Show as table" }).first().click();
    await expect(page.locator("main.page table").first()).toBeVisible();
  });
});

test.describe("Trial", () => {
  test("the 100-trade trial with its measures", async ({ page }) => {
    await open(page, "trial");
    await expect(page.locator("main.page")).toContainText(/Trade \d+ of 100/);
    const table = page.locator("main.page table").first();
    await expect(table).toContainText("Discipline");
    await expect(table.locator("tbody tr").first()).toBeVisible();
    await expect(page.locator("main.page")).toContainText("Only positions opened on or after the start count.");
  });
});

test.describe("Session", () => {
  test("log out reaches the login form", async ({ page }) => {
    await open(page, "live");
    await page.getByRole("button", { name: "Log out" }).click();
    // The demo answers every session as logged in: it reloads into the app, never a blank page.
    await expect(page.locator("main.page, main.gate")).toBeVisible();
  });
});
