// Browser part of ai.weekly: the feature's switch in the AI settings, the day it is sent, and a preview or a send now.
import { definePlugin, useT } from "@sealpilot/plugin-client";
import { useState } from "react";
import { api, errorText, FeatureRow, type Feature, type RowProps } from "../../ai-all/client/kit";
import { strings } from "./i18n";

function Extra({ f, save }: { f: Feature; save: (s: Record<string, unknown>) => Promise<void> }) {
  const t = useT();
  const [running, setRunning] = useState(false);
  const [text, setText] = useState("");
  const [err, setErr] = useState("");
  const run = async (send: boolean) => {
    setErr("");
    setRunning(true);
    try {
      const r = await api<{ title: string; text: string; delivered: number }>("POST", "/p/ai.weekly/weekly", { send });
      setText(`${r.title}\n\n${r.text}${send ? `\n\n${t("reportSent", { n: r.delivered })}` : ""}`);
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setRunning(false);
    }
  };
  return (
    <>
      <div className="inline feature-extra">
        <label className="inline-label">
          {t("aiWeeklyDay")}
          <select value={Number(f.settings.weekly_day ?? 7)} onChange={(e) => save({ weekly_day: Number(e.target.value) })}>
            {[1, 2, 3, 4, 5, 6, 7].map((d) => (
              <option key={d} value={d}>
                {t(`wd_${d}`)}
              </option>
            ))}
          </select>
        </label>
        <button type="button" className="link" disabled={running} onClick={() => run(false)}>
          {running ? t("aiWriting") : t("aiWeeklyPreview")}
        </button>
        <button type="button" className="link" disabled={running} onClick={() => run(true)}>
          {t("aiWeeklySend")}
        </button>
      </div>
      {text && <pre className="report">{text}</pre>}
      {err && <p className="error">{err}</p>}
    </>
  );
}

export default definePlugin({
  id: "ai.weekly",
  i18n: strings,
  apply(ctx) {
    ctx.slots.register<RowProps>({ name: "settings.section", key: "ai.feature", order: 70 }, (p) => (
      <FeatureRow name="weekly_review" {...p} extra={(f, save) => <Extra f={f} save={save} />} />
    ));
  },
});
