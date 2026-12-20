// Candles around one closed trade, drawn with the bathy-chart WebGL engine: entry and exit arrows,
// dashed entry and exit prices across the holding time, and optional extra fills.
import { SkeletonBlock } from "@sealpilot/ui";
import { useEffect, useRef, useState } from "react";
import { Chart, DARK_THEME, LIGHT_THEME, type Marker, type Theme } from "bathy-chart";
import { api, errorText, type TripRow } from "./api";
import { money } from "./format";
import { useT } from "./i18n";

/** Who the candles come from, as shown under the chart. */
const SOURCES: Record<string, string> = { okx: "OKX", binance: "Binance", coinbase: "Coinbase", kraken: "Kraken", tastytrade: "tastytrade" };

type Candles = { source: string; inst: string; bar_ms: number; rows: [number, number, number, number, number, number][] };
/** Extra fills to mark on the chart (entries, adds, exits). */
export type Mark = { ts: number; px: number; side: "buy" | "sell" };

const US = 1000; // the engine counts time in µs

/** Lead-in before the entry when the trade is replayed on SealHelm. */
const REPLAY_LEAD_MS = 30 * 60_000;

/** A bar replay of the trade on SealHelm's order-flow charts (Binance USDⓈ-M perpetual of the same coin),
 * starting a little before the entry. */
export function sealhelmUrl(trip: TripRow): string {
  const base = trip.base.toUpperCase();
  const at = Math.floor((trip.opened_ms - REPLAY_LEAD_MS) / 60_000) * 60_000;
  const q = new URLSearchParams({ asset: base, venue: "binance", market: "linear_perp", at: String(at), replay: "1" });
  return `https://sealhelm.top/workspace/${encodeURIComponent(`${base}USDT`)}?${q}`;
}

function themeFrom(el: HTMLElement): Theme {
  const css = getComputedStyle(el);
  const v = (name: string) => css.getPropertyValue(name).trim();
  const dark = window.matchMedia("(prefers-color-scheme: dark)").matches;
  return {
    ...(dark ? DARK_THEME : LIGHT_THEME),
    background: v("--card"),
    grid: v("--line"),
    text: v("--text"),
    mutedText: v("--muted"),
    axisLine: v("--line"),
    accent: v("--accent"),
    fontFamily: css.fontFamily,
    fontSize: 11,
  };
}

export function TradeChart({ trip, marks }: { trip: TripRow; marks?: Mark[] }) {
  const t = useT();
  const box = useRef<HTMLDivElement>(null);
  const [data, setData] = useState<Candles | null>(null);
  const [err, setErr] = useState("");

  useEffect(() => {
    const q = new URLSearchParams({ account: String(trip.account_id), inst: trip.inst, base: trip.base, from: String(trip.opened_ms), to: String(trip.closed_ms) });
    let live = true;
    api<Candles>("GET", `/candles?${q}`).then(
      (c) => live && setData(c),
      (e) => live && setErr(errorText(e)),
    );
    return () => {
      live = false;
    };
  }, [trip.account_id, trip.inst, trip.base, trip.opened_ms, trip.closed_ms]);

  useEffect(() => {
    const el = box.current;
    if (!el || !data || data.rows.length === 0) return;
    const css = getComputedStyle(el);
    const pos = css.getPropertyValue("--pos").trim();
    const neg = css.getPropertyValue("--neg").trim();
    const muted = css.getPropertyValue("--muted").trim();
    const bar = data.bar_ms * US;
    const chart = new Chart(el, { theme: themeFrom(el), follow: false, earliest: data.rows[0][0] * US, latest: data.rows[data.rows.length - 1][0] * US + bar });
    chart.main.addCandles({ interval: bar, upColor: pos, downColor: neg }).setData(
      data.rows.map(([time, open, high, low, close]) => ({ time: time * US, open, high, low, close })),
    );
    const long = trip.dir === "long";
    const from = trip.opened_ms * US;
    const to = trip.closed_ms * US;
    chart.main.addLevels().setData([
      { price: trip.entry_px, color: muted, dash: [4, 4], from, to },
      { price: trip.exit_px, color: trip.net >= 0 ? pos : neg, dash: [4, 4], from, to, label: `${t("exit")} ${money(trip.net)}`, labelAt: "end" },
    ]);
    const items: Marker[] = [
      { time: from, price: trip.entry_px, side: long ? "below" : "above", color: long ? pos : neg, label: t("entry") },
      { time: to, price: trip.exit_px, side: long ? "above" : "below", color: long ? neg : pos },
    ];
    for (const m of marks ?? []) items.push({ time: m.ts * US, price: m.px, side: m.side === "buy" ? "below" : "above", color: m.side === "buy" ? pos : neg });
    chart.main.addMarkers().setData(items);
    chart.setVisibleRange({ from: data.rows[0][0] * US, to: data.rows[data.rows.length - 1][0] * US + bar }, { animate: false });
    return () => chart.destroy();
  }, [data, trip, marks, t]);

  return (
    <div className="trade-chart">
      <div className="trade-chart-head">
        <span className="muted small">{data ? t("chartSource", { src: SOURCES[data.source] ?? data.source, inst: data.inst }) : err ? "" : t("chartLoading")}</span>
        <a className="sealhelm-link" href={sealhelmUrl(trip)} target="_blank" rel="noopener">
          {t("openInSealhelm")} ↗
        </a>
      </div>
      {err ? (
        <p className="error small">{t("chartFailed", { e: err })}</p>
      ) : data && data.rows.length === 0 ? (
        <p className="muted small">{t("chartEmpty")}</p>
      ) : (
        <div ref={box} className="trade-chart-canvas" aria-busy={!data}>
          {!data && <SkeletonBlock height="100%" />}
        </div>
      )}
    </div>
  );
}
