// The app's loading placeholders, one per page, drawn with the same classes as the page they stand in for so
// the content lands where the skeleton was (no jump). Built from @sealpilot/ui's skeleton pieces.
import { ErrorState, Loading, Skeleton, SkeletonBlock, SkeletonRows, SkeletonSettings, SkeletonText, Spinner, useDelayedLoading } from "@sealpilot/ui";
import type { ReactNode } from "react";
import { errorText } from "./api";
import { useT } from "./i18n";
import { usePlugins } from "./plugins/host";
import "./loading.css";

/** The finding headline: two lines at the h1's size, and the line under it. */
function FindingSkel({ sub = true }: { sub?: boolean }) {
  return (
    <header className="finding skel-finding">
      <h1>
        {/* A third line only on a phone, where the headline wraps to three. */}
        <SkeletonText lines={3} widths={["92%", "54%", "40%"]} />
      </h1>
      {sub && <Skeleton className="finding-sub" width={180} />}
    </header>
  );
}

function FactsSkel({ n = 4 }: { n?: number }) {
  return (
    <dl className="facts">
      {Array.from({ length: n }, (_, i) => (
        <div className="fact" key={i}>
          <dt>
            <Skeleton width={70 + ((i * 23) % 40)} />
          </dt>
          <dd>
            <Skeleton width={96 + ((i * 31) % 50)} />
          </dd>
        </div>
      ))}
    </dl>
  );
}

function TableSkel({ cols, rows = 5, numeric = [] }: { cols: number; rows?: number; numeric?: number[] }) {
  return (
    <table className="skel-table">
      <thead>
        <tr>
          {Array.from({ length: cols }, (_, c) => (
            <th key={c} className={numeric.includes(c) ? "r" : undefined}>
              <Skeleton width={`${40 + ((c * 17) % 35)}%`} />
            </th>
          ))}
        </tr>
      </thead>
      <tbody>
        <SkeletonRows rows={rows} cols={cols} numeric={numeric} />
      </tbody>
    </table>
  );
}

function SecSkel({ children, title = 140 }: { children: ReactNode; title?: number }) {
  return (
    <div className="log-sec">
      <h2>
        <Skeleton width={title} />
      </h2>
      {children}
    </div>
  );
}

export function LiveSkeleton() {
  const t = useT();
  return (
    <Loading className="skel-stack" label={t("ldLive")}>
      <FindingSkel />
      <FactsSkel n={2} />
      <SecSkel>
        <TableSkel cols={9} rows={3} numeric={[2, 3, 4, 5, 6, 7, 8]} />
      </SecSkel>
      <SecSkel title={110}>
        <TableSkel cols={5} rows={2} numeric={[3, 4]} />
      </SecSkel>
      <SecSkel title={120}>
        <SkeletonText lines={4} widths={["88%", "30%", "72%", "26%"]} />
      </SecSkel>
    </Loading>
  );
}

/** Dashboard, under its filters (which are drawn for real, so they never move). */
export function DashboardSkeleton() {
  const t = useT();
  return (
    <Loading className="skel-stack" label={t("ldDashboard")}>
      <FindingSkel />
      <FactsSkel n={4} />
      <section className="log-sec plot">
        <h2>
          <Skeleton width={110} />
        </h2>
        <SkeletonBlock height="auto" className="skel-chart" />
      </section>
      <section className="log-sec plot">
        <h2>
          <Skeleton width={90} />
        </h2>
        <SkeletonBlock height="auto" className="skel-chart skel-chart-bars" />
      </section>
    </Loading>
  );
}

/** Trades: the headline while the list loads (filters and the table header are drawn for real). */
export function TradesHeadSkeleton({ facts = false }: { facts?: boolean }) {
  return (
    <>
      <FindingSkel />
      {facts && (
        <dl className="facts quiet journal-facts">
          {[0, 1].map((i) => (
            <div className="fact" key={i}>
              <dt>
                <Skeleton width={70} />
              </dt>
              <dd>
                <Skeleton width={64} />
              </dd>
              <dd className="fact-sub">
                <Skeleton width={110} />
              </dd>
            </div>
          ))}
        </dl>
      )}
    </>
  );
}

/** Rows for the trades table body while it loads. */
export function TradesRowsSkeleton({ cols = 10 }: { cols?: number }) {
  return <SkeletonRows rows={8} cols={cols} numeric={[3, 4, 5, 6, 7, 8]} />;
}

/**
 * The Accounts page's cards while the list loads: as many as the list had last time in this browser (else two),
 * each laid out like a real card (title and kind, stats, key-checked line, actions), so nothing moves when the
 * cards arrive.
 */
export function AccountsSkeleton({ n = 2 }: { n?: number }) {
  const t = useT();
  return (
    <Loading as="div" label={t("ldAccounts")}>
      <ul className="acct-grid">
        {Array.from({ length: n }, (_, i) => (
          <li className="acct-card" key={i}>
            <div className="acct-head">
              <Skeleton shape="block" width={34} height={34} />
              <div className="acct-title skel-grow">
                <Skeleton width="46%" className="skel-acct-title" />
                <Skeleton width="30%" className="skel-acct-kind" />
              </div>
            </div>
            <div className="acct-stats">
              <Skeleton width="min(330px, 100%)" className="skel-acct-stat" />
              <Skeleton shape="block" width={84} className="skel-acct-pill" />
            </div>
            <p className="muted small key-checked">
              <Skeleton width="44%" className="skel-acct-checked" />
            </p>
            <div className="acct-actions">
              <Skeleton shape="block" width={92} className="skel-acct-btn" />
              <Skeleton shape="block" width={106} className="skel-acct-btn" />
            </div>
          </li>
        ))}
      </ul>
    </Loading>
  );
}

export function ChannelsSkeleton() {
  const t = useT();
  return (
    <Loading label={t("ldChannels")} className="skel-stack-sm">
      <h3 className="ch-label">
        <Skeleton width={110} />
      </h3>
      <ul className="ch-list">
        {[0, 1].map((i) => (
          <li className="ch-row" key={i}>
            <Skeleton shape="block" width={36} height={36} />
            <div className="ch-row-main">
              <Skeleton width={i ? "40%" : "52%"} />
              <Skeleton width="28%" />
            </div>
            <div className="ch-row-actions">
              <Skeleton shape="block" width={84} height={34} />
              <Skeleton shape="block" width={60} height={34} className="skel-ghost" />
              <Skeleton shape="block" width={38} height={22} />
            </div>
          </li>
        ))}
      </ul>
    </Loading>
  );
}

export function PluginsSkeleton({ n = 5 }: { n?: number }) {
  const t = useT();
  return (
    <Loading label={t("ldPlugins")}>
      <ul className="plg-list">
        {Array.from({ length: n }, (_, i) => (
          <li className="plg-item" key={i}>
            <div className="plg-head">
              <div className="skel-grow">
                <Skeleton width={`${30 + ((i * 13) % 20)}%`} />
                <Skeleton width="22%" />
              </div>
              <Skeleton shape="block" width={38} height={22} />
            </div>
            <Skeleton width={`${60 + ((i * 17) % 30)}%`} />
          </li>
        ))}
      </ul>
    </Loading>
  );
}

export function MarketSkeleton({ n = 6 }: { n?: number }) {
  const t = useT();
  return (
    <Loading label={t("ldMarket")}>
      <ul className="plg-grid">
        {Array.from({ length: n }, (_, i) => (
          <li className="plg-card skel-market-card" key={i}>
            <div className="skel-market-main">
              <Skeleton width={`${44 + ((i * 11) % 25)}%`} />
              <Skeleton width="36%" />
              <SkeletonText lines={2} />
            </div>
            <div className="plg-card-foot">
              <Skeleton width="38%" />
              <Skeleton shape="block" width={78} height={38} />
            </div>
          </li>
        ))}
      </ul>
    </Loading>
  );
}

/** The Rules page while the rules engine's plugin starts: title, intro, then setting rows. */
export function RulesSkeleton() {
  const t = useT();
  return (
    <Loading as="section" label={t("ldRules")}>
      <h2>
        <Skeleton width={120} />
      </h2>
      <SkeletonText lines={2} widths={["70%", "40%"]} />
      <Skeleton shape="block" width={180} height={38} />
      <SkeletonSettings rows={11} />
    </Loading>
  );
}

/** A trade's chart while its code loads (the chart then shows its own placeholder while candles load). */
export function ChartSkeleton() {
  const t = useT();
  return (
    <Loading className="trade-chart" label={t("ldChart")} delay={0}>
      <div className="trade-chart-head">
        <Skeleton width={180} />
      </div>
      <div className="trade-chart-canvas">
        <SkeletonBlock height="100%" />
      </div>
    </Loading>
  );
}

/** Any other page before the shell knows the accounts. */
export function PageSkeleton() {
  const t = useT();
  return (
    <Loading as="section" className="log" label={t("ldPage")}>
      <FindingSkel />
      <FactsSkel n={3} />
      <SecSkel>
        <SkeletonBlock height={180} />
      </SecSkel>
    </Loading>
  );
}

/** Before the session is known: the mark and a ring, centred, after 150 ms. */
export function SessionSplash() {
  const t = useT();
  const shown = useDelayedLoading(true);
  return (
    <main className="splash" aria-busy="true">
      {shown && (
        <div className="splash-in">
          <img src="/favicon.svg" alt="" width={40} height={40} />
          <Spinner size={18} label={t("ldSession")} />
        </div>
      )}
    </main>
  );
}

/** A page whose first request failed: what happened and a retry. */
export function LoadError({ error, onRetry, title }: { error: unknown; onRetry: () => unknown; title?: string }) {
  const t = useT();
  return <ErrorState title={title ?? t("ldErrPage")} detail={typeof error === "string" ? error : errorText(error)} onRetry={onRetry} retryLabel={t("ldRetry")} />;
}

/**
 * What a plugin's page shows when it has nothing to draw: a skeleton while plugins load, an error with a retry
 * when its bundle failed, else the usual "no plugin" note.
 */
export function PluginPageFallback({ plugin, empty }: { plugin?: string; empty: ReactNode }) {
  const t = useT();
  const ctl = usePlugins();
  const why = plugin ? ctl.failed.get(plugin) : undefined;
  if (!ctl.loaded || (ctl.loading && !why)) return <PageSkeleton />;
  if (why) return <ErrorState title={t("ldPluginErrTitle", { name: plugin ?? "" })} detail={`${t("ldPluginErrBody")} (${why})`} onRetry={ctl.reload} retryLabel={t("ldRetry")} />;
  if (ctl.listError) return <ErrorState title={t("ldErrPage")} detail={ctl.listError} onRetry={ctl.reload} retryLabel={t("ldRetry")} />;
  return <>{empty}</>;
}

