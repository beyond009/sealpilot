// Is the monitoring itself working? The sidebar pill (the watchdog's view, GET /api/ops/status) and the pipeline
// self-test card on the Channels page (POST /api/ops/selftest; PUT for the weekly schedule).
import { useCallback, useEffect, useState } from "react";
import { BusyLabel, useAction, useToast } from "@sealpilot/ui";
import { api, errorText } from "./api";
import { dateTime } from "./format";
import { useT } from "./i18n";
import "./ops.css";

export type StageId = "event" | "engines" | "sink" | "notify" | "report";

export type SelftestStage = { id: StageId; ok: boolean; ms: number; detail: string };

export type SelftestChannel = { name: string; kind: string; label: string; ok: boolean; error?: string };

export type SelftestReport = {
  ok: boolean;
  trigger: "manual" | "weekly";
  started_ms: number;
  total_ms: number;
  lang: string;
  stages: SelftestStage[];
  channels: SelftestChannel[];
  /** Rules the engines said the synthetic trade broke. */
  rules: string[];
  /** The [TEST] message as sent. */
  message: string;
  /** The daily report's lines for the synthetic trade (a preview, never sent). */
  report: string;
};

export type MonitorState = "ok" | "stalled" | "idle";

export type OpsStatus = {
  now_ms: number;
  monitor: {
    state: MonitorState;
    last_pass_ms: number | null;
    monitor_age_s: number;
    accounts: { id: number; last_ok_ms: number | null; stream: "up" | "down" | "none"; down_since_ms: number | null }[];
  };
  /** Accounts whose stream has been down for more than 10 minutes. */
  streams_down: number[];
  selftest: { weekly: boolean; next_ms: number | null; last: SelftestReport | null };
};

/** The watchdog's view, refreshed every minute. */
export function useOpsStatus(): [OpsStatus | null, () => void] {
  const [s, setS] = useState<OpsStatus | null>(null);
  const load = useCallback(() => {
    api<OpsStatus>("GET", "/ops/status").then(setS, () => {});
  }, []);
  useEffect(() => {
    load();
    const id = setInterval(load, 60_000);
    return () => clearInterval(id);
  }, [load]);
  return [s, load];
}

/** What the pill says: stalled beats a stream outage beats ok. Nothing to watch: no pill. */
export function pillState(s: OpsStatus | null): "ok" | "stalled" | "stream" | null {
  if (!s || s.monitor.state === "idle") return null;
  if (s.monitor.state === "stalled") return "stalled";
  if (s.streams_down.length > 0) return "stream";
  return "ok";
}

/** "Monitoring ok / stalled" in the sidebar's footer; opens the Channels page, where the self-test is. */
export function MonitorPill({ collapsed, onOpen }: { collapsed: boolean; onOpen: () => void }) {
  const t = useT();
  const [s] = useOpsStatus();
  const state = pillState(s);
  if (!state || !s) return null;
  const label = t(`opsPill_${state}`);
  const when = s.monitor.last_pass_ms ? t("opsPillLast", { t: dateTime(s.monitor.last_pass_ms) }) : t("opsPillNoPass");
  const title = `${label} · ${when}`;
  return (
    <button className={`ops-pill ${state}`} onClick={onOpen} title={collapsed ? title : when} aria-label={title}>
      <span className="ops-dot" aria-hidden />
      <span className="ops-pill-text">{label}</span>
    </button>
  );
}

function ruleName(t: ReturnType<typeof useT>, id: string) {
  const k = `r_${id}`;
  const v = t(k);
  return v === k ? id : v;
}

function stageDetail(t: ReturnType<typeof useT>, r: SelftestReport, s: SelftestStage): string {
  switch (s.id) {
    case "event":
      return s.ok ? t("stDetail_event") : s.detail;
    case "engines":
      if (!s.ok) return t("stDetail_engines_none");
      return r.rules.length ? t("stDetail_engines_fired", { rules: r.rules.map((x) => ruleName(t, x)).join(t("listSep")) }) : t("stDetail_engines_quiet");
    case "sink":
      return s.ok ? t("stDetail_sink") : t("stDetail_sink_none");
    case "notify": {
      if (r.channels.length === 0) return t("stDetail_notify_none");
      return t("stDetail_notify", { ok: r.channels.filter((c) => c.ok).length, n: r.channels.length });
    }
    case "report":
      return t("stDetail_report");
  }
}

function Mark({ ok }: { ok: boolean }) {
  return (
    <span className={`st-mark ${ok ? "ok" : "bad"}`} aria-hidden>
      <svg viewBox="0 0 24 24">{ok ? <path d="m5 12.5 4.2 4L19 7" /> : <path d="M7 7l10 10M17 7 7 17" />}</svg>
    </span>
  );
}

/** The result of one run: every stage ticked or crossed with its time, then the channels. */
export function SelftestResult({ r }: { r: SelftestReport }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  return (
    <div className={`st-result ${r.ok ? "ok" : "bad"}`} role="status" aria-live="polite">
      <div className="st-result-head">
        <Mark ok={r.ok} />
        <strong>{r.ok ? t("stAllOk") : t("stSomeFailed")}</strong>
        <span className="muted small">
          {t("stTook", { ms: r.total_ms })} · {r.trigger === "weekly" ? t("stWeeklyRun") : t("stManualRun")} · {dateTime(r.started_ms)}
        </span>
      </div>
      <ol className="st-stages">
        {r.stages.map((s) => (
          <li key={s.id} className={s.ok ? "ok" : "bad"}>
            <Mark ok={s.ok} />
            <span className="st-name">{t(`stage_${s.id}`)}</span>
            <span className="st-detail muted">{stageDetail(t, r, s)}</span>
            <span className="st-ms">{t("stMs", { ms: s.ms })}</span>
          </li>
        ))}
      </ol>
      {r.channels.length > 0 && (
        <div className="st-channels">
          <span className="muted small">{t("stChannels")}</span>
          <ul>
            {r.channels.map((c) => (
              <li key={c.name} className={c.ok ? "ok" : "bad"} title={c.error ?? undefined}>
                <Mark ok={c.ok} />
                <span>{c.label || (c.kind === "webpush" ? t("choice_device") : t(`ch_${c.kind}`))}</span>
                {!c.ok && <span className="st-err">{t("stRefused")}</span>}
              </li>
            ))}
          </ul>
        </div>
      )}
      <button className="link st-toggle" onClick={() => setOpen(!open)} aria-expanded={open}>
        {open ? t("stHideText") : t("stShowText")}
      </button>
      {open && (
        <div className="st-texts">
          <div>
            <span className="muted small">{t("stMessage")}</span>
            <pre>{r.message}</pre>
          </div>
          <div>
            <span className="muted small">{t("stReport")}</span>
            <pre>{r.report}</pre>
          </div>
        </div>
      )}
    </div>
  );
}

/** The Channels page's card: send a test alert now, or once a week. */
export function SelftestCard() {
  const t = useT();
  const toast = useToast();
  const [status, reload] = useOpsStatus();
  const [result, setResult] = useState<SelftestReport | null>(null);
  const [weekly, setWeekly] = useState<{ on: boolean; next: number | null } | null>(null);
  useEffect(() => {
    if (status && weekly === null) setWeekly({ on: status.selftest.weekly, next: status.selftest.next_ms });
    if (status && result === null && status.selftest.last) setResult(status.selftest.last);
  }, [status, weekly, result]);
  const run = useAction(() => api<SelftestReport>("POST", "/ops/selftest"), {
    onOk: (r) => {
      setResult(r);
      reload();
    },
    onError: (e) => toast.error(errorText(e)),
  });
  const setWeek = async (on: boolean) => {
    try {
      const v = await api<{ weekly: boolean; next_ms: number | null }>("PUT", "/ops/selftest", { weekly: on });
      setWeekly({ on: v.weekly, next: v.next_ms });
    } catch (e) {
      toast.error(errorText(e));
    }
  };
  return (
    <div className="st-card" id="selftest">
      <div className="st-card-head">
        <div>
          <h3>{t("stTitle")}</h3>
          <p className="muted small">{t("stIntro")}</p>
        </div>
        <button className="ch-btn" onClick={() => run.run()} disabled={run.busy} aria-busy={run.busy}>
          <BusyLabel state={run.state} busyText={t("stRunning")}>
            {t("stSend")}
          </BusyLabel>
        </button>
      </div>
      <label className="st-weekly">
        <span className="ch-switch">
          <input type="checkbox" role="switch" checked={weekly?.on ?? false} disabled={weekly === null} onChange={(e) => setWeek(e.target.checked)} />
          <span aria-hidden />
        </span>
        <span>
          {t("stWeekly")}
          <span className="muted small">{weekly?.on && weekly.next ? ` · ${t("stNext", { t: dateTime(weekly.next) })}` : ` · ${t("stWeeklyOff")}`}</span>
        </span>
      </label>
      {result && <SelftestResult r={result} />}
    </div>
  );
}
