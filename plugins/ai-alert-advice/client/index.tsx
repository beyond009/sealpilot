// Browser part of ai.alert-advice: the feature's switch in the AI settings and the hourly limit on advice.
import { definePlugin, useT } from "@sealpilot/plugin-client";
import { FeatureRow, type Feature, type RowProps } from "../../ai-all/client/kit";
import { strings } from "./i18n";

function Extra({ f, save }: { f: Feature; save: (s: Record<string, unknown>) => Promise<void> }) {
  const t = useT();
  const limit = Number(f.settings.alert_hourly_limit ?? 0);
  return (
    <div className="inline feature-extra">
      <label className="inline-label">
        {t("aiAlertLimit")}
        <input
          type="number"
          min="0"
          defaultValue={limit}
          onBlur={(e) => {
            const n = Number(e.target.value);
            if (n !== limit) save({ alert_hourly_limit: n });
          }}
        />
      </label>
    </div>
  );
}

export default definePlugin({
  id: "ai.alert-advice",
  i18n: strings,
  apply(ctx) {
    ctx.slots.register<RowProps>({ name: "settings.section", key: "ai.feature", order: 80 }, (p) => (
      <FeatureRow name="alert_advice" {...p} extra={(f, save) => <Extra f={f} save={save} />} />
    ));
  },
});
