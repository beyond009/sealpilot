// An official-style plugin that runs in the page. It shows the whole ctx surface:
// a dashboard card fed by its own backend (useRemote), an event that invalidates the cache and
// toasts, an apply-time effect, i18n, and a settings section that can be made to crash to show
// that one contribution's failure stays local.
import { definePlugin, useEvent, usePlugin, useRemote, useT } from "@sealpilot/plugin-client";
import { Button, Card, Chip, Field, Stat } from "@sealpilot/ui";
import { useState } from "react";

interface Summary {
  trades: number;
  net: number;
  winRate: number;
}

function TodayCard() {
  const ctx = usePlugin();
  const t = useT();
  const { data, loading, error } = useRemote<Summary>("summary");
  const [last, setLast] = useState<string | null>(null);
  useEvent<{ key: string }>("trade.closed", (p) => setLast(p.key));
  const net = data?.net ?? 0;
  return (
    <Card
      title={t("title")}
      subtitle={t("subtitle")}
      actions={<Chip tone="ok">{t("inPage")}</Chip>}
      data-testid="hello-card"
    >
      {error ? (
        <p className="sp-neg">{error.message}</p>
      ) : (
        <div className="sp-stats">
          <Stat label={t("trades")} value={loading && !data ? "…" : String(data?.trades ?? 0)} />
          <Stat label={t("net")} value={`${net >= 0 ? "+" : "−"}${Math.abs(net).toFixed(2)}`} tone={net >= 0 ? "pos" : "neg"} />
          <Stat label={t("winRate")} value={`${Math.round((data?.winRate ?? 0) * 100)}%`} sub={last ? t("lastClosed", { key: last }) : undefined} />
        </div>
      )}
      <div style={{ display: "flex", gap: 8 }}>
        <Button variant="secondary" size="small" onClick={() => ctx.invalidate("summary")}>
          {t("refresh")}
        </Button>
        <Button
          variant="secondary"
          size="small"
          onClick={async () => {
            const pick = await ctx.ui.dialog({
              title: t("dlgTitle"),
              body: t("dlgBody"),
              actions: [
                { id: "no", label: t("no"), kind: "secondary" },
                { id: "yes", label: t("yes") },
              ],
            });
            if (pick) ctx.ui.toast({ text: t("picked", { pick }), kind: "ok" });
          }}
        >
          {t("ask")}
        </Button>
      </div>
    </Card>
  );
}

function SettingsSection() {
  const t = useT();
  const [crash, setCrash] = useState(false);
  if (crash) throw new Error("the example settings section crashed on purpose");
  return (
    <Card title={t("settings")} data-testid="hello-settings">
      <Field label={t("threshold")} hint={t("thresholdHint")}>
        <input className="sp-input" type="number" defaultValue={3} />
      </Field>
      <div>
        <Button variant="danger" size="small" onClick={() => setCrash(true)}>
          {t("crash")}
        </Button>
      </div>
    </Card>
  );
}

export default definePlugin({
  id: "sealpilot.hello",
  inject: ["trades"],
  i18n: {
    en: {
      title: "Today",
      subtitle: "From the plugin's own backend",
      inPage: "in-page",
      trades: "Closed trades",
      net: "Net",
      winRate: "Win rate",
      lastClosed: "last: {key}",
      refresh: "Refresh",
      ask: "Ask",
      dlgTitle: "Keep the streak?",
      dlgBody: "This dialog is drawn by the host.\n\nPlugins only send text.",
      yes: "Yes",
      no: "No",
      picked: "You chose {pick}",
      closed: "Trade {key} closed",
      settings: "Example settings",
      threshold: "Loss streak alert",
      thresholdHint: "Trades in a row",
      crash: "Crash this section",
    },
    zh: {
      title: "今日",
      subtitle: "来自插件自己的后端",
      inPage: "页内",
      trades: "已平仓",
      net: "净盈亏",
      winRate: "胜率",
      lastClosed: "最近：{key}",
      refresh: "刷新",
      ask: "询问",
      dlgTitle: "继续保持？",
      dlgBody: "这个对话框由宿主绘制。\n\n插件只传文字。",
      yes: "是",
      no: "否",
      picked: "你选了 {pick}",
      closed: "交易 {key} 已平仓",
      settings: "示例设置",
      threshold: "连亏提醒",
      thresholdHint: "连续几笔",
      crash: "让这一节崩溃",
    },
  },
  apply(ctx) {
    ctx.slots.register({ name: "dashboard.card", key: "today", order: 10 }, TodayCard);
    ctx.slots.register({ name: "settings.section", key: "main", order: 50 }, SettingsSection);
    ctx.on<{ key: string }>("trade.closed", (p) => {
      ctx.invalidate("summary");
      ctx.ui.toast(ctx.t("closed", { key: p.key }));
    });
    // An apply-time effect: undone when the plugin is disabled.
    ctx.effect(
      () => {
        document.documentElement.dataset.helloPlugin = "on";
        return null;
      },
      () => {
        delete document.documentElement.dataset.helloPlugin;
      },
    );
  },
});
