// Shared browser code of the official AI plugins (ai.chat, ai.mind, ai.precedent, ai.coach, ai.review, ai.daily,
// ai.weekly, ai.alert-advice). Each plugin bundles what it uses; nothing here is a plugin of its own.
//
// - The plugins run in the page (official), so they call their own routes (/api/p/<id>/...) with fetch and use the
//   app's class names; strings come from each plugin's own i18n bundle (the keys below are in every bundle that
//   uses them, see i18n.ts).
// - The AI page (the app's shell) renders the `ai.tab` tabs and, in its settings, the `settings.section`
//   contributions keyed "ai.feature" (one switch row per feature) and "ai.mcp". It passes the rows
//   `{connected, rev}`: whether a model is connected, and a counter that changes when the connection is saved.
import { usePlugin, useRemote, useT } from "@sealpilot/plugin-client";
import { useEffect, useState, type ReactNode } from "react";
import { api, ApiError, errorText } from "../../../web/src/api";
import "./ai.css";

export { api, ApiError, errorText };
export { dateTime, money, price } from "../../../web/src/format";
export { Markdown } from "./md";
export { AiIcon, BusyButton, EmptyState, ErrorState, Skeleton, SkeletonCards, Sparkline, Spinner, useKt } from "./ui";
import { AiIcon, EmptyState, ErrorState, SkeletonCards, Spinner, useKt } from "./ui";

/** The feature switch and its settings in the owner's AI settings (rpc `feature`). */
export interface Feature {
  on: boolean;
  ai_on: boolean;
  model: string;
  settings: Record<string, unknown>;
  ready: boolean;
  why: string | null;
}

/** This plugin's feature, from the cache at once and refreshed in the background (another plugin's switch can
 * change it: turning one on while AI was off starts from a clean slate). */
export function useFeature(): Feature | undefined {
  const r = useRemote<Feature>("feature");
  useEffect(() => {
    if (r.data) r.refresh();
    // Once per mount.
  }, []);
  return r.data;
}

/** Asks the AI page to show one of its tabs ("settings", or a plugin's tab as "<plugin>/<key>"). */
export function openAiTab(tab: string) {
  window.dispatchEvent(new CustomEvent("sealpilot:ai-tab", { detail: tab }));
}

/** What a tab shows while its feature is off: why, and the way to the settings. */
export function FeatureOff({ title, text, icon }: { title?: string; text: string; wide?: boolean; icon?: string }) {
  const t = useT();
  return (
    <EmptyState
      icon={icon ?? "sparkle"}
      title={title}
      text={text}
      action={
        <button className="secondary" onClick={() => openAiTab("settings")}>
          {t("aiOpenSettings")}
        </button>
      }
    />
  );
}

/** A tab that shows `children` while the feature is on. */
export function FeatureTab({ off, children }: { off: { title?: string; text: string; wide?: boolean; icon?: string }; children: ReactNode }) {
  const f = useFeature();
  if (!f) return <SkeletonCards n={2} />;
  return f.on ? <>{children}</> : <FeatureOff {...off} />;
}

export interface RowProps {
  connected?: boolean;
  rev?: number;
  /** Requests in the last 30 days, by feature name (the AI page passes them from its usage). */
  usage?: Record<string, number>;
}

/** The icon of each feature's switch row. */
export const FEATURE_ICONS: Record<string, string> = {
  ask: "chat",
  mind: "mind",
  precedent: "precedent",
  rule_coach: "coach",
  trade_review: "review",
  daily_note: "daily",
  weekly_review: "weekly",
  alert_advice: "alert",
};

/**
 * One feature's switch in the AI settings: the name and what it does, saved as soon as it is switched. `extra`
 * renders below while the feature is on, with `save(settings)` for the feature's own settings.
 */
export function FeatureRow({
  name,
  connected,
  rev,
  usage,
  extra,
}: RowProps & { name: string; extra?: (f: Feature, save: (settings: Record<string, unknown>) => Promise<void>, busy: boolean) => ReactNode }) {
  const t = useT();
  const kt = useKt();
  const ctx = usePlugin();
  const r = useRemote<Feature>("feature");
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState(false);
  const [err, setErr] = useState("");
  const [last, setLast] = useState<{ on?: boolean; settings?: Record<string, unknown> } | null>(null);
  useEffect(() => {
    if (rev) r.refresh();
    // On a new connection only.
  }, [rev]);
  const f = r.data;
  if (!f)
    return r.error ? (
      <div className="ai-feature">
        <ErrorState compact text={r.error.message} onRetry={() => r.refresh()} />
      </div>
    ) : (
      <div className="ai-feature is-loading">
        <div className="ai-frow">
          <span className="ai-frow-icon">
            <AiIcon name={FEATURE_ICONS[name] ?? "sparkle"} />
          </span>
          <span className="ai-frow-text">
            <strong>{t(`aiF_${name}`)}</strong>
            <span className="ai-skel-line" style={{ width: "70%", marginTop: 6 }} />
          </span>
          <span className="ai-frow-ctl">
            <Spinner />
          </span>
        </div>
      </div>
    );
  const set = async (body: { on?: boolean; settings?: Record<string, unknown> }) => {
    setErr("");
    setBusy(true);
    setLast(body);
    try {
      await ctx.remote.call("set_feature", body);
      ctx.invalidate("feature");
      setNote(true);
      setTimeout(() => setNote(false), 1600);
    } catch (e) {
      setErr(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  const ok = connected !== false;
  const n = usage?.[name];
  const id = `ai-f-${name}`;
  return (
    <div className={["ai-feature", ok ? "" : "off is-disabled", f.on ? "is-on" : "is-off"].filter(Boolean).join(" ")}>
      <div className="ai-frow">
        <span className="ai-frow-icon">
          <AiIcon name={FEATURE_ICONS[name] ?? "sparkle"} />
        </span>
        <label className="ai-frow-text" htmlFor={id}>
          <strong>{t(`aiF_${name}`)}</strong>
          <span className="ai-frow-desc">{t(`aiF_${name}_desc`)}</span>
          {usage && f.on && <span className="ai-frow-meta">{n ? kt("kUsage30", { n }) : kt("kNoUsage")}</span>}
        </label>
        <span className="ai-frow-ctl">
          {busy ? (
            <Spinner label={kt("kSaving")} />
          ) : (
            note && (
              <span className="ai-saved" role="status">
                <AiIcon name="check" size={14} />
                {kt("kSaved")}
              </span>
            )
          )}
          <input id={id} type="checkbox" role="switch" className="switch" checked={f.on} disabled={!ok || busy} onChange={(e) => set({ on: e.target.checked })} />
        </span>
        {f.on && extra && <div className="ai-frow-extra">{extra(f, (settings) => set({ settings }), busy)}</div>}
        {err && (
          <div className="ai-frow-err">
            <ErrorState compact text={err} onRetry={last ? () => set(last) : undefined} />
          </div>
        )}
      </div>
    </div>
  );
}

export function CopyButton({ text }: { text: string }) {
  const t = useT();
  const [done, setDone] = useState(false);
  return (
    <button
      type="button"
      className="link small"
      onClick={() =>
        navigator.clipboard?.writeText(text).then(() => {
          setDone(true);
          setTimeout(() => setDone(false), 1500);
        })
      }
    >
      {done ? t("aiCopied") : t("aiCopy")}
    </button>
  );
}

/** The plugin's own route: /api/p/<plugin><path>. */
export const own = (plugin: string, path: string) => `/p/${plugin}${path}`;
