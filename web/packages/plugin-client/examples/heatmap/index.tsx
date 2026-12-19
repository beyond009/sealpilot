// A third-party dashboard card: net result by weekday and hour, from the plugin's own backend.
// The same source runs sandboxed (normal case) or in the page (developer mode host).
import { definePlugin, usePlugin, useRemote, useT } from "@sealpilot/plugin-client";
import { Button, Card, Chip, Empty } from "@sealpilot/ui";
import { useState } from "react";

interface ByHour {
  /** 7 rows (Mon..Sun) of 24 net results. */
  cells: number[][];
  currency: string;
}

const DAYS = { en: ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"], zh: ["一", "二", "三", "四", "五", "六", "日"] };

function cellColour(v: number, max: number): string {
  if (!v || !max) return "color-mix(in srgb, var(--muted) 8%, transparent)";
  const pct = Math.round(18 + 72 * Math.min(1, Math.abs(v) / max));
  return `color-mix(in srgb, var(${v > 0 ? "--pos" : "--neg"}) ${pct}%, transparent)`;
}

function Heatmap() {
  const ctx = usePlugin();
  const t = useT();
  const { data, loading, error } = useRemote<ByHour>("byHour");
  const [hover, setHover] = useState<{ d: number; h: number } | null>(null);
  const days = DAYS[ctx.lang];
  const max = data ? Math.max(...data.cells.flat().map(Math.abs)) : 0;
  const hv = hover && data ? data.cells[hover.d][hover.h] : null;

  return (
    <Card
      title={t("title")}
      subtitle={hover && hv != null ? t("cell", { day: days[hover.d], hour: hover.h, v: hv.toFixed(2) }) : t("subtitle")}
      actions={<Chip>{t("vendor")}</Chip>}
      data-testid="heatmap-card"
    >
      {error ? (
        <Empty title={t("error")}>{error.message}</Empty>
      ) : !data ? (
        <div className="sp-muted sp-small">{loading ? t("loading") : ""}</div>
      ) : (
        <div role="img" aria-label={t("title")} style={{ display: "grid", gridTemplateColumns: "28px repeat(24, minmax(0, 1fr))", gap: 2 }}>
          <span />
          {Array.from({ length: 24 }, (_, h) => (
            <span key={h} className="sp-muted" style={{ fontSize: 10, textAlign: "center" }}>
              {h % 6 === 0 ? h : ""}
            </span>
          ))}
          {data.cells.map((row, d) => (
            <div key={d} style={{ display: "contents" }}>
              <span className="sp-muted" style={{ fontSize: 11, lineHeight: "16px" }}>
                {days[d]}
              </span>
              {row.map((v, h) => (
                <span
                  key={h}
                  onMouseEnter={() => setHover({ d, h })}
                  onMouseLeave={() => setHover(null)}
                  style={{ height: 16, borderRadius: 3, background: cellColour(v, max), outline: hover?.d === d && hover.h === h ? "1px solid var(--text)" : "none" }}
                />
              ))}
            </div>
          ))}
        </div>
      )}
      <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
        <Button
          variant="secondary"
          size="small"
          onClick={() =>
            ctx.ui.dialog({
              title: t("aboutTitle"),
              body: t("aboutBody", { currency: data?.currency ?? "USDT" }),
            })
          }
        >
          {t("about")}
        </Button>
        <Button variant="link" size="small" onClick={() => ctx.ui.open("https://example.com/acme/heatmap")}>
          {t("docs")}
        </Button>
      </div>
    </Card>
  );
}

export default definePlugin({
  id: "acme.heatmap",
  inject: ["trades"],
  i18n: {
    en: {
      title: "By hour",
      subtitle: "Net result by weekday and hour (local time)",
      cell: "{day} {hour}:00 — net {v}",
      vendor: "third-party",
      loading: "Loading…",
      error: "Could not load",
      about: "About",
      aboutTitle: "How this is counted",
      aboutBody: "Each cell sums the net result ({currency}) of trades closed in that hour.\n\nBlue is profit, red is loss.",
      docs: "Docs",
    },
    zh: {
      title: "按时段",
      subtitle: "按星期与小时的净盈亏（本地时间）",
      cell: "周{day} {hour}:00 — 净 {v}",
      vendor: "第三方",
      loading: "加载中…",
      error: "无法加载",
      about: "说明",
      aboutTitle: "统计方法",
      aboutBody: "每格是该小时内平仓交易的净盈亏（{currency}）之和。\n\n蓝色为盈利，红色为亏损。",
      docs: "文档",
    },
  },
  apply(ctx) {
    ctx.slots.register({ name: "dashboard.card", key: "heatmap", order: 40 }, Heatmap);
    ctx.on("trade.closed", () => ctx.invalidate("byHour"));
  },
});
