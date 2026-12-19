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
export function FeatureOff({ title, text, wide }: { title?: string; text: string; wide?: boolean }) {
  const t = useT();
  return (
    <div className={wide ? "card precedent-off" : "card"}>
      {title && <h3>{title}</h3>}
      <p className="muted">{text}</p>
      <button className="secondary" onClick={() => openAiTab("settings")}>
        {t("aiOpenSettings")}
      </button>
    </div>
  );
}

/** A tab that shows `children` while the feature is on. */
export function FeatureTab({ off, children }: { off: { title?: string; text: string; wide?: boolean }; children: ReactNode }) {
  const f = useFeature();
  if (!f) return null;
  return f.on ? <>{children}</> : <FeatureOff {...off} />;
}

export interface RowProps {
  connected?: boolean;
  rev?: number;
}

/**
 * One feature's switch in the AI settings: the name and what it does, saved as soon as it is switched. `extra`
 * renders below while the feature is on, with `save(settings)` for the feature's own settings.
 */
export function FeatureRow({
  name,
  connected,
  rev,
  extra,
}: RowProps & { name: string; extra?: (f: Feature, save: (settings: Record<string, unknown>) => Promise<void>, busy: boolean) => ReactNode }) {
  const t = useT();
  const ctx = usePlugin();
  const r = useRemote<Feature>("feature");
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState(false);
  const [err, setErr] = useState("");
  useEffect(() => {
    if (rev) r.refresh();
    // On a new connection only.
  }, [rev]);
  const f = r.data;
  if (!f) return r.error ? <p className="error">{r.error.message}</p> : null;
  const set = async (body: { on?: boolean; settings?: Record<string, unknown> }) => {
    setErr("");
    setBusy(true);
    try {
      await ctx.remote.call("set_feature", body);
      ctx.invalidate("feature");
      setNote(true);
      setTimeout(() => setNote(false), 1500);
    } catch (e) {
      setErr(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  const ok = connected !== false;
  return (
    <div className={ok ? "ai-feature" : "ai-feature off"}>
      <label className="toggle-row">
        <span>
          <strong>{t(`aiF_${name}`)}</strong>
          <span className="muted small block">{t(`aiF_${name}_desc`)}</span>
        </span>
        <span className="inline">
          {note && <span className="ok small">{t("aiAutoSaved")}</span>}
          <input type="checkbox" className="switch" checked={f.on} disabled={!ok || busy} onChange={(e) => set({ on: e.target.checked })} />
        </span>
      </label>
      {f.on && extra?.(f, (settings) => set({ settings }), busy)}
      {err && <p className="error">{err}</p>}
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
