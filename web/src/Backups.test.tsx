import { afterEach, describe, expect, it, vi } from "vitest";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ToastProvider } from "@sealpilot/ui";
import { BackupsCard, bytes, type BackupView } from "./Backups";
import { dicts, LangContext } from "./i18n";

describe("bytes", () => {
  it("reads like a size", () => {
    expect(bytes(null)).toBe("—");
    expect(bytes(512)).toBe("512 B");
    expect(bytes(1536)).toBe("1.5 KB");
    expect(bytes(4_404_019)).toBe("4.2 MB");
    expect(bytes(300 * 1024 * 1024)).toBe("300 MB");
  });
});

describe("backup strings", () => {
  it("every key exists in both languages", () => {
    const en = Object.keys(dicts.en).filter((k) => k.startsWith("bk"));
    const zh = Object.keys(dicts.zh).filter((k) => k.startsWith("bk"));
    expect(en.length).toBeGreaterThan(30);
    expect(zh.sort()).toEqual(en.sort());
  });
  it("tell the owner to keep the private key and master key off the server", () => {
    expect(dicts.en.bkKeysHow).toContain("{cmd}");
    expect(dicts.zh.bkKeysHow).toContain("{cmd}");
    expect(dicts.en.bkMaster).toContain("master");
    expect(dicts.zh.bkMaster).toContain("主密钥");
  });
});

const view: BackupView = {
  enabled: true,
  hour: 3,
  recipients: ["age1abc"],
  github: null,
  github_token_set: false,
  dir: "/data/backups",
  next_run_at: Date.UTC(2026, 11, 21, 3),
  running: false,
  status: { last_ok_at: null, last_size: null, last_file: null, last_destinations: [], last_attempt_at: null, last_error: null, last_error_at: null, alerted: false },
};

function reply(status: number, body: unknown) {
  return Promise.resolve(new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } }));
}

describe("BackupsCard", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    document.body.innerHTML = "";
  });

  it("shows a run in progress, then the result", async () => {
    let finish: (r: Response) => void = () => {};
    const fetchMock = vi.spyOn(globalThis, "fetch").mockImplementation((input, init) => {
      const url = String(input);
      if (url.endsWith("/api/backup") && (!init || init.method === "GET")) return reply(200, view);
      if (url.endsWith("/api/backup/run")) return new Promise((r) => (finish = r));
      return reply(404, {});
    });
    const el = document.createElement("div");
    document.body.append(el);
    const root = createRoot(el);
    await act(async () => {
      root.render(
        <LangContext.Provider value={{ lang: "en", setLang: () => {} }}>
          <ToastProvider>
            <BackupsCard />
          </ToastProvider>
        </LangContext.Provider>,
      );
    });
    expect(el.textContent).toContain("Never");
    expect(el.textContent).toContain("This server");
    const button = [...el.querySelectorAll("button")].find((b) => b.textContent?.includes("Back up now"))!;
    await act(async () => button.click());
    expect(button.disabled).toBe(true);
    expect(el.querySelector(".bk-state-running")).not.toBeNull();
    const done = { ...view, status: { ...view.status, last_ok_at: Date.now(), last_size: 2048, last_destinations: ["local"] } };
    await act(async () => {
      finish(new Response(JSON.stringify(done), { status: 200 }));
      await new Promise((r) => setTimeout(r, 0));
    });
    expect(el.textContent).toContain("2.0 KB");
    expect(fetchMock).toHaveBeenCalledWith("/api/backup/run", expect.objectContaining({ method: "POST" }));
    act(() => root.unmount());
  });

  it("shows the failure from the server", async () => {
    const failed = { ...view, status: { ...view.status, last_error: "GitHub: HTTP 401", last_error_at: Date.now(), last_attempt_at: Date.now() } };
    vi.spyOn(globalThis, "fetch").mockImplementation(() => reply(200, failed));
    const el = document.createElement("div");
    document.body.append(el);
    const root = createRoot(el);
    await act(async () => {
      root.render(
        <LangContext.Provider value={{ lang: "zh", setLang: () => {} }}>
          <ToastProvider>
            <BackupsCard />
          </ToastProvider>
        </LangContext.Provider>,
      );
    });
    expect(el.querySelector(".bk-state-failing")?.textContent).toBe("失败");
    expect(el.querySelector('[role="alert"]')?.textContent).toContain("GitHub: HTTP 401");
    act(() => root.unmount());
  });
});
