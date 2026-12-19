// Progress of a Binance full-history download on an account card. The server walks back a year at a time
// (a trade file and an income file per year) until a year has no fills or it reaches Binance's first
// futures data (September 2019); each year's files take Binance minutes to prepare. So the bar counts the
// years done against the most there can be, and names the year being prepared.
import { ProgressBar } from "@sealpilot/ui";
import { useEffect, useState } from "react";
import { api, type HistoryJob } from "./api";
import { useT } from "./i18n";

const BINANCE_FUTURES_START = 1_567_296_000_000;
const YEAR = 365 * 86_400_000;
const POLL_MS = 4000;

export type HistoryStep = { done: number; total: number; current: { start: number; end: number } | null };

/** Years done, the most there can be, and the year being prepared now. */
export function historyStep(jobs: HistoryJob[], now = Date.now()): HistoryStep {
  const total = Math.max(1, Math.ceil((now - BINANCE_FUTURES_START) / YEAR));
  const years = new Map<number, { trade?: string; income?: string; start: number; end: number }>();
  for (const j of jobs) {
    if (j.kind !== "trade" && j.kind !== "income") continue;
    // Requests for the same year are a day or so apart at most; key on the year's end, rounded to a day.
    const k = Math.round(j.end_ms / 86_400_000);
    const y = years.get(k) ?? { start: j.start_ms, end: j.end_ms };
    // Newest first from the server: keep the newest status per kind.
    if (y[j.kind] === undefined) y[j.kind] = j.status;
    years.set(k, y);
  }
  let done = 0;
  let current: HistoryStep["current"] = null;
  for (const y of [...years.values()].sort((a, b) => b.end - a.end)) {
    if (y.trade === "done" && y.income === "done") done++;
    else if (!current && y.trade !== "failed" && y.income !== "failed") current = { start: y.start, end: y.end };
  }
  return { done: Math.min(done, total), total, current };
}

const yearSpan = (s: number, e: number) => {
  const a = new Date(s).getUTCFullYear();
  const b = new Date(e).getUTCFullYear();
  return a === b ? String(a) : `${a}–${b}`;
};

export function HistoryProgress({ account }: { account: number }) {
  const t = useT();
  const [jobs, setJobs] = useState<HistoryJob[] | null>(null);
  useEffect(() => {
    let live = true;
    const load = () => api<HistoryJob[]>("GET", `/accounts/${account}/history-jobs`).then((j) => live && setJobs(j), () => {});
    void load();
    const id = setInterval(load, POLL_MS);
    return () => {
      live = false;
      clearInterval(id);
    };
  }, [account]);
  const step = jobs ? historyStep(jobs) : null;
  const label = step?.current ? t("histYear", { year: yearSpan(step.current.start, step.current.end) }) : t("histStarting");
  return (
    <div className="acct-progress">
      <ProgressBar
        value={step && step.done > 0 ? step.done / step.total : null}
        label={label}
        ariaLabel={t("histTitle")}
        detail={step ? t("histYears", { done: step.done, total: step.total }) : undefined}
      />
      <p className="acct-progress-note">{t("histNote")}</p>
    </div>
  );
}
