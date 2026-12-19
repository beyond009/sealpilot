// Browser part of ai.mind (心态): the AI page's state tab, a banner on the Live page on a rough day (a losing
// streak of three, or down on the day) that opens the calm-down chat, and the feature's switch.
import { definePlugin, useT } from "@sealpilot/plugin-client";
import { useEffect, useState } from "react";
import { api, FeatureRow, FeatureTab, money, useFeature, type RowProps } from "../../ai-all/client/kit";
import { strings } from "./i18n";
import { CALM_OPEN, Mind, type MindView } from "./mind";

function MindTab() {
  const t = useT();
  return (
    <FeatureTab off={{ title: t("mindIntro"), text: t("mindOff"), icon: "mind" }}>
      <Mind />
    </FeatureTab>
  );
}

function CalmBanner() {
  const t = useT();
  const f = useFeature();
  const [v, setV] = useState<MindView | null>(null);
  useEffect(() => {
    if (f?.on) api<MindView>("GET", "/p/ai.mind/mind").then(setV, () => {});
  }, [f?.on]);
  if (!f?.on || !v) return null;
  const d = v.today_facts;
  if (!(d.losing_streak_now >= 3 || d.net_today < 0)) return null;
  return (
    <div className="card calm-card rough">
      <div>
        <h3>{t("mindCalmTitle")}</h3>
        <p className="muted small">
          {d.closed_today > 0 ? t("mindToday", { n: d.closed_today, net: money(d.net_today) }) : t("mindTodayNone")}
          {d.losing_streak_now >= 2 && ` ${t("mindStreak", { n: d.losing_streak_now })}`}
        </p>
      </div>
      <button
        onClick={() => {
          sessionStorage.setItem("sealpilot.aiTab", "ai.mind/mind");
          sessionStorage.setItem(CALM_OPEN, "1");
          window.location.hash = "ai";
        }}
      >
        {t("mindCalmStart")}
      </button>
    </div>
  );
}

export default definePlugin({
  id: "ai.mind",
  i18n: strings,
  apply(ctx) {
    ctx.slots.register({ name: "ai.tab", key: "mind", order: 40 }, MindTab);
    ctx.slots.register({ name: "live.banner", key: "calm", order: 10 }, CalmBanner);
    ctx.slots.register<RowProps>({ name: "settings.section", key: "ai.feature", order: 20 }, (p) => <FeatureRow name="mind" {...p} />);
  },
});
