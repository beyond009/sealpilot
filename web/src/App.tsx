import { useCallback, useContext, useEffect, useRef, useState } from "react";
import { api, errorText, OfflineError, type Account, type Session } from "./api";
import { Dashboard } from "./Dashboard";
import { Channels } from "./Channels";
import { Live } from "./Live";
import { Accounts, ExLogo } from "./Accounts";
import { Trades } from "./Trades";
import { AiPage } from "./Ai";
import { browserZone } from "./format";
import "./customrules.css";
import { LangContext, initialLang, useT, type Lang } from "./i18n";
import { IconAccounts, IconCalendar, IconChannels, IconDashboard, IconLanguage, IconLive, IconLogout, IconPhone, IconPlugins, IconPriceAlert, IconRules, IconSidebar, IconSpark, IconTrades, IconTrial } from "./icons";
import { MorePage, OfflineBanner, TabBar, UpdateBanner, useStandalone, type MoreEntry, type TabPage } from "./Pwa";
import { clearOfflineData } from "./pwa/register";
import { Plugins } from "./Plugins";
import { MonitorPill } from "./Ops";
import { useEngineState } from "./ruleEngines";
import { PluginsProvider, usePlugins } from "./plugins/host";
import { Slot, usePluginHost, useSlotList, type Contribution } from "@sealpilot/plugin-client/host";
import { BusyLabel, RouteProgress, ToastProvider } from "@sealpilot/ui";
import { LiveSkeleton, PageSkeleton, PluginPageFallback, RulesSkeleton, SessionSplash } from "./loading";
import { SourceUrlContext, safeSourceUrl, useSourceUrl } from "./source";

export function App() {
  const [lang, setLangState] = useState<Lang>(initialLang);
  const setLang = (l: Lang) => {
    localStorage.setItem("sealpilot.lang", l);
    setLangState(l);
  };
  const [session, setSession] = useState<Session | null>(null);
  const refresh = useCallback(() => {
    api<Session>("GET", "/session").then(setSession, (e) =>
      // The installed app with no network: if this device kept data from a signed-in visit, show it (read-only,
      // marked offline); signing out removed it. Otherwise the sign-in page, as before.
      setSession(e instanceof OfflineError && e.cachedAt ? { setup_needed: false, logged_in: true } : { setup_needed: false, logged_in: false }),
    );
  }, []);
  useEffect(refresh, [refresh]);
  useEffect(() => {
    document.documentElement.lang = lang === "zh" ? "zh-CN" : "en";
  }, [lang]);

  return (
    <LangContext.Provider value={{ lang, setLang }}>
      <SourceUrlContext.Provider value={safeSourceUrl(session?.source_url)}>
      <ToastProvider dismissLabel={lang === "zh" ? "关闭" : "Dismiss"}>
      {session === null ? <SessionSplash /> : session.setup_needed ? (
        <Gate mode="setup" onDone={refresh} />
      ) : !session.logged_in ? (
        <Gate mode="login" onDone={refresh} />
      ) : (
        <PluginsProvider>
          <Shell onLogout={refresh} />
        </PluginsProvider>
      )}
      </ToastProvider>
      </SourceUrlContext.Provider>
    </LangContext.Provider>
  );
}

function LangSwitch({ className = "link" }: { className?: string }) {
  const { lang, setLang } = useLangCtx();
  return (
    <button className={className} onClick={() => setLang(lang === "zh" ? "en" : "zh")} aria-label={lang === "zh" ? "English" : "中文"}>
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
        <button disabled={busy} aria-busy={busy}>
          <BusyLabel state={busy ? "busy" : "idle"}>{mode === "setup" ? t("create") : t("login")}</BusyLabel>
        </button>
      </form>
      <LangSwitch />
      <SourceLink className="gate-source" />
      </div>
    </main>
  );
}

/** AGPL-3.0 §13: a link to the source of the running version (SEALPILOT_SOURCE_URL, default the upstream repo). */
function SourceLink({ className }: { className?: string }) {
  const t = useT();
  return (
    <a className={className} href={useSourceUrl()} target="_blank" rel="noreferrer">
      {t("sourceLink")}
    </a>
  );
}

type Page = "live" | "price-alerts" | "dashboard" | "calendar" | "trades" | "trial" | "ai" | "accounts" | "rules" | "channels" | "plugins" | "plugin" | "more";
// Grouped by what the trader is doing: keeping watch now, reviewing what happened, setting up.
const PAGES: { id: Page; label: string; icon: () => React.ReactElement; group: "watch" | "review" | "setup" }[] = [
  { id: "live", label: "navLive", icon: IconLive, group: "watch" },
  { id: "price-alerts", label: "navPriceAlerts", icon: IconPriceAlert, group: "watch" },
  { id: "rules", label: "navRules", icon: IconRules, group: "watch" },
  { id: "channels", label: "navChannels", icon: IconChannels, group: "watch" },
  { id: "dashboard", label: "navDashboard", icon: IconDashboard, group: "review" },
  { id: "calendar", label: "navCalendar", icon: IconCalendar, group: "review" },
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
  // "#more": the installed app's More tab (install, notifications, version; every page that is not a tab).
  if (h === "more") return "more";
  return PAGES.some((p) => p.id === h) ? (h as Page) : "live";
};
const pluginPageFromHash = (): { plugin: string; key: string } | null => {
  const [h, plugin, key] = window.location.hash.slice(1).split("/");
  return h === "p" && plugin && key ? { plugin: decodeURIComponent(plugin), key: decodeURIComponent(key) } : null;
};

/** Built-in plugins whose nav.page has a fixed place in the sidebar (page id → plugin): shown there, at its old
 * address, only while the plugin contributes it; not repeated among the plugin pages. */
const PLACED: Partial<Record<Page, { plugin: string; key: string }>> = {
  "price-alerts": { plugin: "sealpilot.price-alerts", key: "price-alerts" },
  calendar: { plugin: "sealpilot.pnl-calendar", key: "calendar" },
  trial: { plugin: "sealpilot.trial", key: "trial" },
};
const placed = (c: { pluginId: string; key: string }) => Object.values(PLACED).some((p) => p?.plugin === c.pluginId && p.key === c.key);

/** Sidebar entries for pages that plugins add (slot nav.page). */
function PluginNav({ current, collapsed, onOpen }: { current: { plugin: string; key: string } | null; collapsed: boolean; onOpen: (plugin: string, key: string) => void }) {
  const t = useT();
  const host = usePluginHost();
  // The rules engine's page is mounted at #rules, in the "watch" group; placed built-ins at their own addresses.
  const pages = useSlotList("nav.page").filter((c) => !isRulesPage(c) && !placed(c));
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
  const host = usePluginHost();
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
  // A new install opens on Accounts, once: only when it would open on Live (no page in the address). Every other
  // page stays reachable without an account (plugins, rules and channels are set up before the first key).
  const landed = useRef(false);
  useEffect(() => {
    api<Account[]>("GET", "/accounts").then((l) => {
      setAccounts(l);
      if (!landed.current && l.length === 0 && pageFromHash() === "live" && !window.location.hash.startsWith("#live")) {
        window.history.replaceState(null, "", "#accounts");
        setPageState("accounts");
      }
      landed.current = true;
    }, () => setAccounts([]));
  }, [page]);
  const logout = async () => {
    await api("POST", "/logout").catch(() => {});
    // The AI chat is kept in this browser; it goes with the session.
    localStorage.removeItem("sealpilot.chat");
    localStorage.removeItem("sealpilot.calm");
    sessionStorage.removeItem("sealpilot.chat");
    // The API answers kept for the offline view go too (the worker also drops them when it sees the sign-out).
    clearOfflineData();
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
  // On a phone the pages are one icon row that scrolls sideways: keep the open page's icon in view.
  useEffect(() => {
    const nav = document.querySelector<HTMLElement>(".side nav");
    const on = nav?.querySelector<HTMLElement>(".nav-item.active");
    if (!nav || !on || nav.scrollWidth <= nav.clientWidth) return;
    const l = on.offsetLeft - nav.offsetLeft;
    if (l < nav.scrollLeft || l + on.offsetWidth > nav.scrollLeft + nav.clientWidth) nav.scrollLeft = l - (nav.clientWidth - on.offsetWidth) / 2;
  }, [page, plugPage, navPages.length]);
  const current = PAGES.find((p) => p.id === page);
  const sub = PAGE_SUB[page];
  const standalone = useStandalone();
  const tab: TabPage = page === "live" || page === "trades" || page === "ai" ? page : "more";
  // The More tab lists every page that is not a tab: built-in ones, then the plugins' pages.
  const moreEntries: MoreEntry[] = [
    ...PAGES.filter((p) => p.id !== "live" && p.id !== "trades" && p.id !== "ai" && (!PLACED[p.id] || hasPlaced(PLACED[p.id]!))).map((p) => ({
      key: p.id,
      label: t(p.label),
      icon: p.icon,
      onOpen: () => setPage(p.id),
    })),
    ...navPages
      .filter((c) => !isRulesPage(c) && !placed(c))
      .map((c) => ({ key: c.id, label: host.displayName(c.pluginId), icon: IconPlugins, onOpen: () => openPluginPage(c.pluginId, c.key) })),
  ];
  return (
    <div className={`${collapsed ? "app collapsed" : "app"}${standalone ? " has-tabs" : ""}`}>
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
          <MonitorPill collapsed={collapsed} onOpen={() => setPage("channels")} />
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
          {!standalone && (
            <button className={page === "more" ? "nav-item side-install active" : "nav-item side-install"} aria-current={page === "more" ? "page" : undefined} aria-label={t("installTitle")} title={t("installTitle")} onClick={() => setPage("more")}>
              <IconPhone />
              <span>{t("installTitle")}</span>
            </button>
          )}
          <div className="side-row">
            <LangSwitch className="nav-item" />
            <button className="nav-item" onClick={logout} aria-label={t("logout")}>
              <IconLogout />
              <span>{t("logout")}</span>
            </button>
          </div>
        </div>
      </aside>
      <RouteProgress navKey={page === "plugin" ? `p/${plugPage?.plugin}/${plugPage?.key}` : page} />
      <main className={page === "trades" ? "page page-wide" : "page"}>
        {import.meta.env.VITE_DEMO === "1" && <p className="demo-bar">{t("demoBar")}</p>}
        <OfflineBanner />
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
        {accounts === null && (page === "live" || page === "price-alerts" || page === "trial" || page === "calendar") ? (
          page === "live" ? <LiveSkeleton /> : <PageSkeleton />
        ) : page === "live" ? (
          <Live accounts={accounts!} onSetupAlerts={() => setPage("channels")} />
        ) : page === "price-alerts" ? (
          <Slot
            name="nav.page"
            filter={(c) => c.pluginId === PLACED["price-alerts"]!.plugin && c.key === PLACED["price-alerts"]!.key}
            props={{ accounts }}
            fallback={<PluginPageFallback plugin={PLACED["price-alerts"]!.plugin} empty={<div className="empty">{t("plgNone")}</div>} />}
          />
        ) : page === "dashboard" ? (
          <Dashboard accounts={accounts ?? []} />
        ) : page === "calendar" ? (
          <Slot
            name="nav.page"
            filter={(c) => c.pluginId === PLACED.calendar!.plugin && c.key === PLACED.calendar!.key}
            props={{ accounts }}
            fallback={<PluginPageFallback plugin={PLACED.calendar!.plugin} empty={<div className="empty">{t("plgNone")}</div>} />}
          />
        ) : page === "trades" ? (
          <Trades accounts={accounts ?? []} />
        ) : page === "trial" ? (
          <Slot
            name="nav.page"
            filter={(c) => c.pluginId === PLACED.trial!.plugin && c.key === PLACED.trial!.key}
            props={{ accounts }}
            fallback={<PluginPageFallback plugin={PLACED.trial!.plugin} empty={<div className="empty">{t("plgNone")}</div>} />}
          />
        ) : page === "ai" ? (
          <AiPage />
        ) : page === "more" ? (
          <MorePage
            entries={moreEntries}
            session={
              <div className="side-row">
                <LangSwitch className="nav-item" />
                <button className="nav-item" onClick={logout} aria-label={t("logout")}>
                  <IconLogout />
                  <span>{t("logout")}</span>
                </button>
              </div>
            }
          />
        ) : page === "accounts" ? (
          <Accounts expected={accounts?.length} />
        ) : page === "rules" ? (
          <Rules />
        ) : page === "plugins" ? (
          <Plugins />
        ) : page === "plugin" ? (
          <Slot
            name="nav.page"
            filter={(c) => c.pluginId === plugPage?.plugin && c.key === plugPage?.key}
            fallback={<PluginPageFallback plugin={plugPage?.plugin} empty={<div className="empty">{t("plgNone")}</div>} />}
          />
        ) : (
          <Channels />
        )}
        {/* The bundled typeface's licence (SIL OFL 1.1) travels with it: web/public/licenses, in every build.
            The source offer (AGPL-3.0) is here and on the sign-in page. */}
        {page === "plugins" && (
          <footer className="app-foot">
            <SourceLink />
            {" · "}
            <a href="/licenses/archivo-OFL.txt" target="_blank" rel="noreferrer">
              {t("fontLicense")}
            </a>
          </footer>
        )}
      </main>
      <UpdateBanner />
      {standalone && <TabBar current={tab} onOpen={(p) => setPage(p)} />}
    </div>
  );
}

/** The rules page of the running rules engine (`rules.*`, slot nav.page key "rules"). */
const isRulesPage = (c: Contribution) => c.key === "rules" && c.pluginId.startsWith("rules.");

/** #rules: the rules engine's page (rules.core by default), then the plugins' settings cards (rules.custom's
 * custom rules, iPhone Health). With no engine on, or only the custom rules (rules.core off), the page says so. */
function Rules() {
  const t = useT();
  const { loaded, failed } = usePlugins();
  const pages = useSlotList("nav.page").filter(isRulesPage);
  const engines = useEngineState();
  if (!loaded) return <RulesSkeleton />;
  const broken = [...failed.keys()].find((id) => id.startsWith("rules."));
  return (
    <section>
      {pages.length > 0 ? (
        <Slot name="nav.page" filter={(c) => c === pages[0]} />
      ) : broken ? (
        <PluginPageFallback plugin={broken} empty={null} />
      ) : engines === null ? (
        <RulesSkeleton />
      ) : engines === "custom_only" ? (
        <>
          <h2>{t("rulesTitle")}</h2>
          <div className="card no-engine core-off" role="alert">
            <p>
              <b>{t("coreOffTitle")}</b> {t("coreOffRules")}
            </p>
            <a className="link" href="#plugins">
              {t("coreOffFix")}
            </a>
          </div>
        </>
      ) : (
        <>
          <h2>{t("rulesTitle")}</h2>
          <div className="card no-engine" role="alert">
            <p>
              <b>{t("noEngineTitle")}</b> {t("noEngineRules")}
            </p>
            <a className="link" href="#plugins">
              {t("noEngineFix")}
            </a>
          </div>
        </>
      )}
      {/* The AI plugins' switches ("ai.feature") and the MCP card ("ai.mcp") are on the AI page's settings tab. */}
      <Slot name="settings.section" className="plugin-sections" filter={(c) => !c.key.startsWith("ai.")} />
    </section>
  );
}
