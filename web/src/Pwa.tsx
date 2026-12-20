// The installed app's pieces: bottom tabs, the More page (install, notifications, version), the offline and
// update banners, and pull-to-refresh.

import { useEffect, useRef, useState, useSyncExternalStore, type ReactElement, type ReactNode } from "react";
import { BusyLabel, useAction, useToast } from "@sealpilot/ui";
import { api, errorText } from "./api";
import { useT } from "./i18n";
import { IconBell, IconCloudOff, IconLive, IconMore, IconPhone, IconRefresh, IconShare, IconSpark, IconTrades } from "./icons";
import { enablePush, localTestNotification, pushSubscribed, pushSupported } from "./push";
import { offlineStore, offlineTime } from "./pwa/offline";
import { currentPlatform, installStore, iosVersion, isStandalone, promptInstall, pushReadiness } from "./pwa/platform";
import { checkForUpdate, clearOfflineData, reloadToUpdate, updateStore } from "./pwa/register";

export function useOffline() {
  return useSyncExternalStore(offlineStore.subscribe, offlineStore.get);
}

/** Opened from the home screen: re-read on a display-mode change (installing from the browser's menu). */
export function useStandalone(): boolean {
  const [on, setOn] = useState(isStandalone);
  useEffect(() => {
    const m = window.matchMedia?.("(display-mode: standalone)");
    const f = () => setOn(isStandalone());
    m?.addEventListener?.("change", f);
    return () => m?.removeEventListener?.("change", f);
  }, []);
  return on;
}

/** "Offline · data from 14:05": the page shows what this device kept; changes wait for the connection. */
export function OfflineBanner() {
  const t = useT();
  const s = useOffline();
  // Ticks so "12-18 14:05" becomes right when the day turns; cheap (once a minute).
  const [, tick] = useState(0);
  useEffect(() => {
    if (!s.offline) return;
    const id = setInterval(() => tick((n) => n + 1), 60_000);
    return () => clearInterval(id);
  }, [s.offline]);
  if (!s.offline) return null;
  return (
    <p className="offline-bar" role="status">
      <IconCloudOff />
      <span>
        <b>{s.since ? t("offlineFrom", { t: offlineTime(s.since) }) : t("offlineNone")}</b> {t("offlineReadOnly")}
      </span>
    </p>
  );
}

/** "A new version is available": the next build is installed and waits for the reload. */
export function UpdateBanner() {
  const t = useT();
  const { waiting } = useSyncExternalStore(updateStore.subscribe, updateStore.get);
  const [later, setLater] = useState(false);
  if (!waiting || later) return null;
  return (
    <div className="update-bar" role="status">
      <IconRefresh />
      <span>{t("updateReady")}</span>
      <button className="link" onClick={() => setLater(true)}>
        {t("updateLater")}
      </button>
      <button onClick={reloadToUpdate}>{t("updateReload")}</button>
    </div>
  );
}

export type TabPage = "live" | "trades" | "ai" | "more";
const TABS: { id: TabPage; label: string; icon: () => ReactElement }[] = [
  { id: "live", label: "navLive", icon: IconLive },
  { id: "trades", label: "navTrades", icon: IconTrades },
  { id: "ai", label: "navAi", icon: IconSpark },
  { id: "more", label: "tabMore", icon: IconMore },
];

/** The installed app's bottom tabs; every other page lives under More. */
export function TabBar({ current, onOpen }: { current: TabPage; onOpen: (p: TabPage) => void }) {
  const t = useT();
  return (
    <nav className="tabbar" aria-label={t("appName")}>
      {TABS.map(({ id, label, icon: Icon }) => (
        <button key={id} className={current === id ? "tab active" : "tab"} aria-current={current === id ? "page" : undefined} onClick={() => onOpen(id)}>
          <Icon />
          <span>{t(label)}</span>
        </button>
      ))}
    </nav>
  );
}

export type MoreEntry = { key: string; label: string; icon: () => ReactElement; onOpen: () => void };

/**
 * #more: in the installed app, the pages that are not tabs, the language and sign-out; everywhere, the app's own
 * settings: install, notifications on this device, offline data and the version.
 */
export function MorePage({ entries, session }: { entries: MoreEntry[]; session: ReactNode }) {
  const t = useT();
  const standalone = useStandalone();
  return (
    <section className="more">
      <h2>{standalone ? t("moreTitle") : t("installTitle")}</h2>
      {standalone && (
        <>
          <h3 className="more-label">{t("morePages")}</h3>
          <div className="more-grid">
            {entries.map(({ key, label, icon: Icon, onOpen }) => (
              <button key={key} className="more-item" onClick={onOpen}>
                <Icon />
                <span>{label}</span>
              </button>
            ))}
          </div>
        </>
      )}
      <h3 className="more-label">{t("moreApp")}</h3>
      <InstallCard />
      <PushCard />
      <AboutCard />
      {standalone && (
        <>
          <h3 className="more-label">{t("moreSession")}</h3>
          <div className="card more-session">{session}</div>
        </>
      )}
    </section>
  );
}

function InstallCard() {
  const t = useT();
  const toast = useToast();
  const standalone = useStandalone();
  const avail = useSyncExternalStore(installStore.subscribe, installStore.get);
  const platform = currentPlatform();
  const install = useAction(promptInstall, { onOk: (ok) => ok && toast.ok(t("installAccepted")) });
  return (
    <div className="card more-card" id="install">
      <div className="more-card-head">
        <IconPhone />
        <h4>{t("installTitle")}</h4>
      </div>
      {standalone || avail === "installed" ? (
        <p className="ok">{t("installed")}</p>
      ) : (
        <>
          <p className="muted">{t("installWhy")}</p>
          {!window.isSecureContext && <p className="warn small">{t("installHttps")}</p>}
          {avail === "available" && (
            <button onClick={() => install.run()} disabled={install.busy} aria-busy={install.busy}>
              <BusyLabel state={install.state}>{t("installBtn")}</BusyLabel>
            </button>
          )}
          {platform === "ios" ? (
            <>
              <ol className="steps">
                <li>
                  {t("installIos1")
                    .split("{icon}")
                    .flatMap((part, i) => (i ? [<span key={i} className="share-glyph" aria-label="Share"><IconShare /></span>, part] : [part]))}
                </li>
                <li>{t("installIos2")}</li>
                <li>{t("installIos3")}</li>
              </ol>
              <p className="muted small">{t("installIosOther")}</p>
            </>
          ) : avail !== "available" ? (
            <ol className="steps">
              {platform === "android" ? (
                <>
                  <li>{t("installAndroid1")}</li>
                  <li>{t("installAndroid2")}</li>
                </>
              ) : (
                <>
                  <li>{t("installDesktop1")}</li>
                  <li>{t("installDesktop2")}</li>
                </>
              )}
            </ol>
          ) : null}
        </>
      )}
    </div>
  );
}

function PushCard() {
  const t = useT();
  const toast = useToast();
  const standalone = useStandalone();
  const ua = navigator.userAgent;
  const readiness = pushReadiness({
    platform: currentPlatform(),
    iosVersion: iosVersion(ua),
    standalone,
    secure: window.isSecureContext,
    supported: pushSupported(),
  });
  const [perm, setPerm] = useState<NotificationPermission | null>(() => ("Notification" in window ? Notification.permission : null));
  const [on, setOn] = useState<boolean | null>(null);
  useEffect(() => {
    if (readiness !== "ok") return;
    let live = true;
    pushSubscribed().then((x) => live && setOn(x), () => live && setOn(false));
    return () => {
      live = false;
    };
  }, [readiness]);
  // Straight from the tap: the permission prompt only shows for a user gesture (iOS), so nothing waits before it.
  const enable = useAction(
    async () => {
      try {
        const id = await enablePush();
        await api("POST", `/push/${id}/test`);
      } finally {
        if ("Notification" in window) setPerm(Notification.permission);
      }
    },
    {
      onOk: () => {
        setOn(true);
        toast.ok(t("pushTestSentNote"));
      },
      onError: (e) => toast.error(/permission/i.test(String(e)) ? t("pushDenied") : errorText(e)),
    },
  );
  const local = useAction(() => localTestNotification(t("pushLocalTitle"), t("pushLocalBody")), { onError: (e) => toast.error(errorText(e)) });
  return (
    <div className="card more-card" id="notifications">
      <div className="more-card-head">
        <IconBell />
        <h4>{t("pushTitle")}</h4>
      </div>
      <p className="muted">{t("pushIntro")}</p>
      {readiness === "insecure" ? (
        <p className="warn small">{t("pushNeedsHttps")}</p>
      ) : readiness === "ios-old" ? (
        <p className="warn small">{t("pushIosOld")}</p>
      ) : readiness === "ios-browser" ? (
        <p className="hint small">{t("pushIosBrowser")}</p>
      ) : readiness === "unsupported" ? (
        <p className="warn small">{t("pushUnsupported")}</p>
      ) : perm === "denied" ? (
        <p className="warn small">{t("pushBlockedHelp")}</p>
      ) : (
        <>
          <p className={on ? "ok small" : "small"}>{on ? t("pushOnHere") : t("pushOffHere")}</p>
          <div className="inline">
            <button onClick={() => enable.run()} disabled={enable.busy} aria-busy={enable.busy}>
              <BusyLabel state={enable.state}>{on ? t("pushTestServer") : t("pushEnable")}</BusyLabel>
            </button>
            {perm === "granted" && (
              <button className="secondary" onClick={() => local.run()} disabled={local.busy} aria-busy={local.busy}>
                <BusyLabel state={local.state}>{t("pushTestLocal")}</BusyLabel>
              </button>
            )}
          </div>
        </>
      )}
      <a className="link small" href="#channels">
        {t("pushManage")}
      </a>
    </div>
  );
}

function AboutCard() {
  const t = useT();
  const toast = useToast();
  const { build, waiting } = useSyncExternalStore(updateStore.subscribe, updateStore.get);
  const check = useAction(checkForUpdate, { onOk: (found) => !found && toast.ok(t("upToDate")) });
  const clear = useAction(async () => clearOfflineData(), { onOk: () => toast.ok(t("offlineDataCleared")) });
  return (
    <div className="card more-card" id="version">
      <div className="more-card-head">
        <IconRefresh />
        <h4>{t("aboutTitle")}</h4>
      </div>
      <p className="muted">{build ? t("aboutBuild", { b: build }) : t("aboutBuildNone")}</p>
      {waiting ? (
        <div className="inline">
          <span>{t("updateReady")}</span>
          <button onClick={reloadToUpdate}>{t("updateReload")}</button>
        </div>
      ) : (
        build && (
          <button className="secondary" onClick={() => check.run()} disabled={check.busy} aria-busy={check.busy}>
            <BusyLabel state={check.state}>{t("checkUpdates")}</BusyLabel>
          </button>
        )
      )}
      {build && (
        <>
          <h4 className="more-sub">{t("offlineDataTitle")}</h4>
          <p className="muted small">{t("offlineDataNote")}</p>
          <button className="link" onClick={() => clear.run()} disabled={clear.busy}>
            {t("offlineDataClear")}
          </button>
        </>
      )}
    </div>
  );
}

const PULL_ARM = 64;
const PULL_MAX = 110;

/**
 * Pull-to-refresh for the installed app (a browser tab has its own). Pulling down at the top of the page shows the
 * indicator; past PULL_ARM, letting go calls onRefresh and the indicator stays until `busy` turns off.
 */
export function PullToRefresh({ onRefresh, busy, children }: { onRefresh: () => void; busy: boolean; children: ReactNode }) {
  const t = useT();
  const standalone = useStandalone();
  const [pull, setPull] = useState(0);
  const [phase, setPhase] = useState<"idle" | "pulling" | "busy">("idle");
  const start = useRef<number | null>(null);
  const pullRef = useRef(0);
  const sawBusy = useRef(false);
  const refresh = useRef(onRefresh);
  refresh.current = onRefresh;
  useEffect(() => {
    if (!standalone) return;
    const down = (e: TouchEvent) => {
      start.current = window.scrollY <= 0 && e.touches.length === 1 ? e.touches[0].clientY : null;
    };
    const move = (e: TouchEvent) => {
      if (start.current === null) return;
      const dy = e.touches[0].clientY - start.current;
      if (dy <= 0 || window.scrollY > 0) {
        if (pullRef.current) {
          pullRef.current = 0;
          setPull(0);
          setPhase("idle");
        }
        return;
      }
      // Resistance: the content follows at half speed, up to PULL_MAX.
      const p = Math.min(PULL_MAX, dy * 0.5);
      pullRef.current = p;
      setPull(p);
      setPhase("pulling");
      if (e.cancelable) e.preventDefault();
    };
    const up = () => {
      if (start.current === null) return;
      start.current = null;
      if (pullRef.current >= PULL_ARM) {
        sawBusy.current = false;
        setPhase("busy");
        setPull(PULL_ARM * 0.75);
        refresh.current();
      } else {
        setPhase("idle");
        setPull(0);
      }
      pullRef.current = 0;
    };
    window.addEventListener("touchstart", down, { passive: true });
    window.addEventListener("touchmove", move, { passive: false });
    window.addEventListener("touchend", up);
    window.addEventListener("touchcancel", up);
    return () => {
      window.removeEventListener("touchstart", down);
      window.removeEventListener("touchmove", move);
      window.removeEventListener("touchend", up);
      window.removeEventListener("touchcancel", up);
    };
  }, [standalone]);
  // The indicator goes once the refresh it started has finished (or after 8 s whatever happens).
  useEffect(() => {
    if (phase !== "busy") return;
    if (busy) sawBusy.current = true;
    else if (sawBusy.current) {
      setPhase("idle");
      setPull(0);
      return;
    }
    const id = setTimeout(() => {
      setPhase("idle");
      setPull(0);
    }, 8000);
    return () => clearTimeout(id);
  }, [phase, busy]);
  if (!standalone) return <>{children}</>;
  const armed = phase === "pulling" && pull >= PULL_ARM;
  return (
    <div className={`ptr ptr-${phase}`} style={{ ["--pull" as string]: `${pull}px` }}>
      <div className="ptr-mark" aria-live="polite">
        <span className={armed ? "ptr-icon armed" : "ptr-icon"} style={phase === "pulling" ? { transform: `rotate(${(pull / PULL_ARM) * 180}deg)` } : undefined}>
          <IconRefresh />
        </span>
        {pull > 24 && <span className="ptr-text">{phase === "busy" ? t("pullBusy") : armed ? t("pullRelease") : t("pullRefresh")}</span>}
      </div>
      <div className="ptr-body">{children}</div>
    </div>
  );
}
