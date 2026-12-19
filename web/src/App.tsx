import { useCallback, useContext, useEffect, useState } from "react";
import { api, errorText, type Account, type RuleSettings, type Session } from "./api";
import { Dashboard } from "./Dashboard";
import { Channels } from "./Channels";
import { CustomRules } from "./CustomRules";
import { Live } from "./Live";
import { Accounts, ExLogo } from "./Accounts";
import { FlagGlyph } from "./RuleFlag";
import { Trades } from "./Trades";
import { AiPage } from "./Ai";
import { allZones, browserZone } from "./format";
import { LangContext, initialLang, useT, type Lang } from "./i18n";
import { IconAccounts, IconChannels, IconDashboard, IconLanguage, IconLive, IconLogout, IconPlugins, IconRules, IconSidebar, IconSpark, IconTrades, IconTrial } from "./icons";
import { Plugins } from "./Plugins";
import { PluginsProvider, usePlugins } from "./plugins/host";
import { Slot, usePluginHost, useSlotList } from "@sealpilot/plugin-client/host";

export function App() {
  const [lang, setLangState] = useState<Lang>(initialLang);
  const setLang = (l: Lang) => {
    localStorage.setItem("sealpilot.lang", l);
    setLangState(l);
  };
  const [session, setSession] = useState<Session | null>(null);
  const refresh = useCallback(() => {
    api<Session>("GET", "/session").then(setSession, () => setSession({ setup_needed: false, logged_in: false }));
  }, []);
  useEffect(refresh, [refresh]);

  return (
    <LangContext.Provider value={{ lang, setLang }}>
      {session === null ? null : session.setup_needed ? (
        <Gate mode="setup" onDone={refresh} />
      ) : !session.logged_in ? (
        <Gate mode="login" onDone={refresh} />
      ) : (
        <PluginsProvider>
          <Shell onLogout={refresh} />
        </PluginsProvider>
      )}
    </LangContext.Provider>
  );
}

function LangSwitch({ className = "link" }: { className?: string }) {
  const { lang, setLang } = useLangCtx();
  return (
    <button className={className} onClick={() => setLang(lang === "zh" ? "en" : "zh")}>
      {className !== "link" && <IconLanguage />}
      <span>{lang === "zh" ? "English" : "中文"}</span>
    </button>
  );
}

function useLangCtx() {
  return useContext(LangContext);
}

function Gate({ mode, onDone }: { mode: "setup" | "login"; onDone: () => void }) {
  const t = useT();
  const [token, setToken] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError("");
    try {
      if (mode === "setup") await api("POST", "/setup", { setup_token: token, password });
      else await api("POST", "/login", { password });
      onDone();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <main className="gate">
      <aside className="gate-brand">
        <div className="gate-mark">
          <img src="/logo.svg" alt="" width={44} height={44} />
          <strong>{t("appName")}</strong>
        </div>
        <h1>{t("tagline")}</h1>
        <ul>
          {(["gate1", "gate2", "gate3"] as const).map((k) => (
            <li key={k}>{t(k)}</li>
          ))}
        </ul>
        <img className="gate-watermark" src="/logo.svg" alt="" />
      </aside>
      <div className="gate-form">
      <form className="card" onSubmit={submit}>
        <h2>{mode === "setup" ? t("setupTitle") : t("loginTitle")}</h2>
        {mode === "setup" && (
          <label>
            {t("setupToken")}
            <input value={token} onChange={(e) => setToken(e.target.value)} autoComplete="off" required />
          </label>
        )}
        <label>
          {t("password")}
          <input
            type="password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            autoComplete={mode === "setup" ? "new-password" : "current-password"}
            required
          />
          {mode === "setup" && <small className="muted">{t("passwordHint")}</small>}
        </label>
        {error && <p className="error">{error}</p>}
        <button disabled={busy}>{mode === "setup" ? t("create") : t("login")}</button>
      </form>
      <LangSwitch />
      </div>
    </main>
  );
}

type Page = "live" | "dashboard" | "trades" | "trial" | "ai" | "accounts" | "rules" | "channels" | "plugins" | "plugin";
// Grouped by what the trader is doing: keeping watch now, reviewing what happened, setting up.
const PAGES: { id: Page; label: string; icon: () => React.ReactElement; group: "watch" | "review" | "setup" }[] = [
  { id: "live", label: "navLive", icon: IconLive, group: "watch" },
  { id: "rules", label: "navRules", icon: IconRules, group: "watch" },
  { id: "channels", label: "navChannels", icon: IconChannels, group: "watch" },
  { id: "dashboard", label: "navDashboard", icon: IconDashboard, group: "review" },
  { id: "trades", label: "navTrades", icon: IconTrades, group: "review" },
  { id: "trial", label: "navTrial", icon: IconTrial, group: "review" },
  { id: "ai", label: "navAi", icon: IconSpark, group: "review" },
  { id: "accounts", label: "navAccounts", icon: IconAccounts, group: "setup" },
  { id: "plugins", label: "navPlugins", icon: IconPlugins, group: "setup" },
];
const GROUPS = [
  ["watch", "navGroupWatch"],
  ["review", "navGroupReview"],
  ["setup", "navGroupSetup"],
] as const;
// Pages that carry no heading of their own get one from the shell.
// Live, Dashboard and Trades open with their own finding as the title.
const PAGE_SUB: Partial<Record<Page, string>> = {};
const pageFromHash = (): Page => {
  // "#trades/t/..." and "#live/plan/..." (links in messages) open a page with something in it.
  const h = window.location.hash.slice(1).split("/")[0];
  // "#p/<plugin>/<key>": a page a plugin adds to the sidebar (slot nav.page).
  if (h === "p") return "plugin";
  return PAGES.some((p) => p.id === h) ? (h as Page) : "live";
};
const pluginPageFromHash = (): { plugin: string; key: string } | null => {
  const [h, plugin, key] = window.location.hash.slice(1).split("/");
  return h === "p" && plugin && key ? { plugin: decodeURIComponent(plugin), key: decodeURIComponent(key) } : null;
};

/** Built-in plugins whose nav.page has a fixed place in the sidebar (page id → plugin): shown there, at its old
 * address, only while the plugin contributes it; not repeated among the plugin pages. */
const PLACED: Partial<Record<Page, { plugin: string; key: string }>> = {
  trial: { plugin: "sealpilot.trial", key: "trial" },
};
const placed = (c: { pluginId: string; key: string }) => Object.values(PLACED).some((p) => p?.plugin === c.pluginId && p.key === c.key);

/** Sidebar entries for pages that plugins add (slot nav.page). */
function PluginNav({ current, collapsed, onOpen }: { current: { plugin: string; key: string } | null; collapsed: boolean; onOpen: (plugin: string, key: string) => void }) {
  const t = useT();
  const host = usePluginHost();
  const pages = useSlotList("nav.page").filter((c) => !placed(c));
  if (pages.length === 0) return null;
  const many = (id: string) => pages.filter((c) => c.pluginId === id).length > 1;
  return (
    <div className="nav-group" role="group" aria-label={t("navGroupPlugins")}>
      {pages.map((c) => {
        const label = many(c.pluginId) ? `${host.displayName(c.pluginId)} · ${c.key}` : host.displayName(c.pluginId);
        const on = current?.plugin === c.pluginId && current.key === c.key;
        return (
          <button key={c.id} className={on ? "nav-item active" : "nav-item"} aria-current={on ? "page" : undefined} title={collapsed ? label : undefined} onClick={() => onOpen(c.pluginId, c.key)}>
            <IconPlugins />
            <span>{label}</span>
          </button>
        );
      })}
    </div>
  );
}

function Shell({ onLogout }: { onLogout: () => void }) {
  const t = useT();
  const [page, setPageState] = useState<Page>(pageFromHash);
  const [plugPage, setPlugPage] = useState(pluginPageFromHash);
  const { devMode } = usePlugins();
  const navPages = useSlotList("nav.page");
  const hasPlaced = (p: { plugin: string; key: string }) => navPages.some((c) => c.pluginId === p.plugin && c.key === p.key);
  const openPluginPage = (plugin: string, key: string) => {
    const h = `#p/${encodeURIComponent(plugin)}/${encodeURIComponent(key)}`;
    if (window.location.hash !== h) window.history.pushState(null, "", h);
    setPlugPage({ plugin, key });
    setPageState("plugin");
  };
  // The page lives in the address (#trades), so a reload or a bookmark comes back to it.
  const setPage = (p: Page) => {
    if (window.location.hash !== `#${p}`) window.history.pushState(null, "", `#${p}`);
    setPageState(p);
  };
  useEffect(() => {
    // The day is cut in the browser's time zone unless one was set by hand on the rules page.
    api("PUT", "/settings/tz", { name: browserZone() }).catch(() => {});
    // The server keeps this address so its messages can link back to a trade or a position.
    api("PUT", "/settings/app-url", { url: window.location.origin }).catch(() => {});
  }, []);
  useEffect(() => {
    const back = () => {
      setPageState(pageFromHash());
      setPlugPage(pluginPageFromHash());
    };
    window.addEventListener("popstate", back);
    return () => window.removeEventListener("popstate", back);
  }, []);
  const [accounts, setAccounts] = useState<Account[] | null>(null);
  useEffect(() => {
    api<Account[]>("GET", "/accounts").then((l) => {
      setAccounts(l);
      if (l.length === 0) setPageState("accounts");
    }, () => setAccounts([]));
  }, [page]);
  const logout = async () => {
    await api("POST", "/logout").catch(() => {});
    // The AI chat is kept in this browser; it goes with the session.
    localStorage.removeItem("sealpilot.chat");
    localStorage.removeItem("sealpilot.calm");
    sessionStorage.removeItem("sealpilot.chat");
    onLogout();
  };
  // Collapsed to an icon rail; remembered in this browser only.
  const [collapsed, setCollapsed] = useState(() => {
    try {
      return localStorage.getItem("sealpilot.sideCollapsed") === "1";
    } catch {
      return false;
    }
  });
  const toggleSide = () => {
    setCollapsed((c) => {
      try {
        localStorage.setItem("sealpilot.sideCollapsed", c ? "0" : "1");
      } catch {
        /* private mode: the choice just isn't kept */
      }
      return !c;
    });
  };
  const current = PAGES.find((p) => p.id === page);
  const sub = PAGE_SUB[page];
  return (
    <div className={collapsed ? "app collapsed" : "app"}>
      <aside className="side">
        <div className="side-brand">
          <img src="/favicon.svg" alt="" width={30} height={30} />
          <strong>{t("appName")}</strong>
          <button className="side-toggle" onClick={toggleSide} aria-label={t(collapsed ? "expandSide" : "collapseSide")} title={t(collapsed ? "expandSide" : "collapseSide")} aria-expanded={!collapsed}>
            <IconSidebar />
          </button>
        </div>
        <nav aria-label={t("appName")}>
          {GROUPS.map(([g, title]) => (
            <div className="nav-group" key={g} role="group" aria-label={t(title)}>
              {PAGES.filter((p) => p.group === g && (!PLACED[p.id] || hasPlaced(PLACED[p.id]!))).map(({ id, label, icon: Icon }) => (
                <button key={id} className={page === id ? "nav-item active" : "nav-item"} aria-current={page === id ? "page" : undefined} title={collapsed ? t(label) : undefined} onClick={() => setPage(id)}>
                  <Icon />
                  <span>{t(label)}</span>
                </button>
              ))}
            </div>
          ))}
          <PluginNav current={page === "plugin" ? plugPage : null} collapsed={collapsed} onOpen={openPluginPage} />
        </nav>
        <div className="side-foot">
          {accounts && accounts.length > 0 && (
            <button className="side-accounts" onClick={() => setPage("accounts")} title={accounts.map((a) => a.label).join(", ")}>
              <span className="logo-stack">
                {accounts.slice(0, 4).map((a) => (
                  <ExLogo key={a.id} ex={a.exchange} size={22} />
                ))}
              </span>
              <span>{t("sideAccounts", { n: accounts.length })}</span>
            </button>
          )}
          <div className="side-row">
            <LangSwitch className="nav-item" />
            <button className="nav-item" onClick={logout}>
              <IconLogout />
              <span>{t("logout")}</span>
            </button>
          </div>
        </div>
      </aside>
      <main className={page === "trades" ? "page page-wide" : "page"}>
        {import.meta.env.VITE_DEMO === "1" && <p className="demo-bar">{t("demoBar")}</p>}
        {devMode && (
          <p className="dev-bar" role="alert">
            {t("plgDevOn")}
          </p>
        )}
        {sub && (
          <header className="page-head">
            <h1>{current ? t(current.label) : ""}</h1>
            <p>{t(sub)}</p>
          </header>
        )}
        {accounts === null ? null : page === "live" ? (
          <Live accounts={accounts} onSetupAlerts={() => setPage("channels")} />
        ) : page === "dashboard" ? (
          <Dashboard accounts={accounts} />
        ) : page === "trades" ? (
          <Trades accounts={accounts} />
        ) : page === "trial" ? (
          <Slot
            name="nav.page"
            filter={(c) => c.pluginId === PLACED.trial!.plugin && c.key === PLACED.trial!.key}
            props={{ accounts }}
            fallback={<div className="empty">{t("plgNone")}</div>}
          />
        ) : page === "ai" ? (
          <AiPage />
        ) : page === "accounts" ? (
          <Accounts />
        ) : page === "rules" ? (
          <Rules />
        ) : page === "plugins" ? (
          <Plugins />
        ) : page === "plugin" ? (
          <Slot
            name="nav.page"
            filter={(c) => c.pluginId === plugPage?.plugin && c.key === plugPage?.key}
            fallback={<div className="empty">{t("plgNone")}</div>}
          />
        ) : (
          <Channels />
        )}
      </main>
    </div>
  );
}

const RULE_KEYS = ["no_stop", "risk_cap", "open_risk", "add_loser", "long_hold", "crowded", "win_rush", "daily_limit", "loss_cap", "liquidation", "off_list"];
const NUM_FIELDS: (keyof RuleSettings)[] = [
  "max_loss_usd",
  "max_open_risk_mult",
  "daily_loss_limit_usd",
  "max_hold_hours",
  "max_same_direction",
  "cooldown_after_win_min",
  "no_stop_grace_min",
  "remind_min",
];

function tzName(m: number): string {
  const sign = m < 0 ? "−" : "+";
  const a = Math.abs(m);
  return `UTC${sign}${Math.floor(a / 60)}${a % 60 ? `:${String(a % 60).padStart(2, "0")}` : ""}`;
}

const browserTz = browserZone();

function Rules() {
  const t = useT();
  const [r, setR] = useState<RuleSettings | null>(null);
  const [watch, setWatch] = useState("");
  const [msg, setMsgText] = useState("");
  const [msgOk, setMsgOk] = useState(false);
  const setMsg = (m: string, ok = false) => {
    setMsgText(m);
    setMsgOk(ok);
  };
  const [report, setReport] = useState("");
  useEffect(() => {
    api<RuleSettings>("GET", "/settings/rules").then((v) => {
      setR(v);
      setWatch(v.watchlist.join(", "));
    }, (e) => setMsg(errorText(e)));
  }, []);
  if (!r) return msg ? <p className="error">{msg}</p> : null;
  const preview = () => api<{ text: string }>("GET", "/report").then((v) => setReport(v.text), (e) => setMsg(errorText(e)));
  const sendReport = () =>
    api<{ text: string; delivered: number }>("POST", "/report").then(
      (v) => {
        setReport(v.text);
        setMsg(t("reportSent", { n: v.delivered }), true);
      },
      (e) => setMsg(errorText(e)),
    );
  const save = async (e: React.FormEvent) => {
    e.preventDefault();
    setMsg("");
    try {
      const watchlist = watch.split(/[,\s，]+/).map((s) => s.trim().toUpperCase()).filter(Boolean);
      const v = await api<RuleSettings>("PUT", "/settings/rules", { ...r, watchlist });
      setR(v);
      setMsg(t("saved"), true);
    } catch (err) {
      setMsg(errorText(err));
    }
  };
  return (
    <section>
      <h2>{t("rulesTitle")}</h2>
      <p className="muted">{t("rulesIntro")}</p>
      <button
        type="button"
        className="secondary coach-entry"
        onClick={() => {
          sessionStorage.setItem("sealpilot.aiTab", "rules");
          window.location.hash = "ai";
        }}
      >
        <IconSpark />
        {t("aiCoachEntry")}
      </button>
      <form className="stack" onSubmit={save}>
        <div className="card">
          <div className="toggles">
            {RULE_KEYS.map((k) => (
              <label key={k} className="toggle-row">
                <span className="rule-name">
                  <FlagGlyph />
                  {t(`r_${k}`)}
                </span>
                <input type="checkbox" className="switch" checked={!!r.enabled[k]} onChange={(e) => setR({ ...r, enabled: { ...r.enabled, [k]: e.target.checked } })} />
              </label>
            ))}
          </div>
        </div>
        <div className="card">
          <div className="grid">
            {NUM_FIELDS.map((k) => (
              <label key={k}>
                {t(`f_${k}`)}
                <input type="number" step="any" min="0" value={r[k] as number} onChange={(e) => setR({ ...r, [k]: Number(e.target.value) })} />
              </label>
            ))}
            <label className="wide">
              {t("f_watchlist")}
              <input value={watch} onChange={(e) => setWatch(e.target.value)} />
            </label>
          </div>
        </div>
        <div className="card">
          <h3>{t("monitorTitle")}</h3>
          <div className="grid">
            <label>
              {t("f_tz")}
              <select value={r.tz_name ?? ""} onChange={(e) => setR({ ...r, tz_name: e.target.value, tz_source: "manual" })}>
                {!r.tz_name && <option value="">{tzName(r.tz_offset_min)}</option>}
                {allZones(r.tz_name, browserTz).map((z) => (
                  <option key={z} value={z}>
                    {z}
                  </option>
                ))}
              </select>
            </label>
            <label>
              {t("f_alert_lang")}
              <select value={r.alert_lang} onChange={(e) => setR({ ...r, alert_lang: e.target.value as "en" | "zh" })}>
                <option value="en">English</option>
                <option value="zh">中文</option>
              </select>
            </label>
            <p className="muted small wide tz-now">
              {t("tzNow", { tz: tzName(r.tz_offset_min), zone: r.tz_name ?? "—", src: t(`tzSrc_${r.tz_source}`) })}
              {r.tz_source === "manual" && r.tz_name !== browserTz && (
                <>
                  {" "}
                  <button type="button" className="link" onClick={() => setR({ ...r, tz_name: browserTz, tz_source: "browser" })}>
                    {t("useBrowserTz", { tz: browserTz })}
                  </button>
                </>
              )}
            </p>
          </div>
          <label className="toggle-row">
            <span>{t("f_note_prompts")}</span>
            <input type="checkbox" className="switch" checked={r.note_prompts} onChange={(e) => setR({ ...r, note_prompts: e.target.checked })} />
          </label>
          <label className="toggle-row">
            <span>{t("f_push_orders")}</span>
            <input type="checkbox" className="switch" checked={r.push_orders} onChange={(e) => setR({ ...r, push_orders: e.target.checked })} />
          </label>
          <div className="toggle-row">
            <label className="inline">
              <span>{t("f_daily_report")}</span>
              <input type="time" value={r.report_at} onChange={(e) => setR({ ...r, report_at: e.target.value })} disabled={!r.daily_report} />
            </label>
            <input type="checkbox" className="switch" aria-label={t("f_daily_report")} checked={r.daily_report} onChange={(e) => setR({ ...r, daily_report: e.target.checked })} />
          </div>
          <div className="inline">
            <button type="button" className="secondary" onClick={preview}>
              {t("previewReport")}
            </button>
            <button type="button" className="secondary" onClick={sendReport}>
              {t("sendReport")}
            </button>
          </div>
          {report && <pre className="report">{report}</pre>}
        </div>
        <div className="savebar">
          {msg ? <span className={msgOk ? "ok" : "error"}>{msg}</span> : <span />}
          <button>{t("save")}</button>
        </div>
      </form>
      <CustomRules />
      {/* The AI plugins' switches ("ai.feature") and the MCP card ("ai.mcp") are on the AI page's settings tab. */}
      <Slot name="settings.section" className="plugin-sections" filter={(c) => !c.key.startsWith("ai.")} />
    </section>
  );
}

