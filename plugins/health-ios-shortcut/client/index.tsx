// Browser part of health.ios-shortcut: a card on the Rules page with the plugin's address and recent sends.
import { definePlugin, useRemote, useT } from "@sealpilot/plugin-client";
import { Card, Empty, SkeletonText, Stat } from "@sealpilot/ui";

interface Day {
  date: string;
  sleep_min: number | null;
  hrv_ms: number | null;
  resting_hr: number | null;
  steps: number | null;
}

interface Status {
  hook_path: string;
  days: Day[];
  last_at: number | null;
}

const fmt = (v: number | null, d = 0) => (v == null ? "—" : v.toLocaleString(undefined, { maximumFractionDigits: d }));

function HealthCard() {
  const t = useT();
  const { data, error, loading } = useRemote<Status>("status");
  const last = data?.days[0];
  return (
    <Card title={t("title")} subtitle={t("subtitle")}>
      {error ? (
        <p style={{ color: "var(--danger)" }}>{error.message}</p>
      ) : loading || !data ? (
        <SkeletonText lines={2} widths={["64%", "40%"]} />
      ) : !last ? (
        <Empty title={t("none")}>{t("how", { path: data.hook_path })}</Empty>
      ) : (
        <>
          <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(120px, 1fr))", gap: 12 }}>
            <Stat label={t("sleep")} value={fmt(last.sleep_min == null ? null : last.sleep_min / 60, 1)} sub={last.date} />
            <Stat label={t("hrv")} value={fmt(last.hrv_ms)} />
            <Stat label={t("rhr")} value={fmt(last.resting_hr)} />
            <Stat label={t("steps")} value={fmt(last.steps)} />
          </div>
          <p style={{ margin: 0, fontSize: 12.5, color: "var(--muted)" }}>
            {t("days", { n: data.days.length })} {data.last_at ? t("last", { at: new Date(data.last_at).toLocaleString() }) : ""}
          </p>
        </>
      )}
    </Card>
  );
}

export default definePlugin({
  id: "health.ios-shortcut",
  i18n: {
    en: {
      title: "iPhone Health",
      subtitle: "Sent each morning by a Shortcut; read by the state-of-mind feature.",
      none: "Nothing received yet",
      how: "Set up the Shortcut on the AI page (State tab), or send to {path} with the token from the Plugins page.",
      sleep: "Sleep (h)",
      hrv: "HRV (ms)",
      rhr: "Resting HR",
      steps: "Steps",
      days: "{n} days stored.",
      last: "Last send {at}.",
    },
    zh: {
      title: "iPhone 健康",
      subtitle: "每天早上由快捷指令发送，供状态记录使用。",
      none: "还没有收到数据",
      how: "在 AI 页面的「状态」中设置快捷指令，或使用插件页面中的令牌发送到 {path}。",
      sleep: "睡眠（小时）",
      hrv: "心率变异性（毫秒）",
      rhr: "静息心率",
      steps: "步数",
      days: "已保存 {n} 天。",
      last: "最近一次发送：{at}。",
    },
  },
  apply(ctx) {
    ctx.slots.register({ name: "settings.section", key: "status", order: 50 }, HealthCard);
  },
});
