// Pure types, helpers, and formatting utilities for sealpilot.price-alerts.

export type Direction = "above" | "below";
export type RepeatMode = "once" | "repeat";
export type AlertFilter = "all" | "active" | "triggered" | "paused";
export type StreamKind = "idle" | "connecting" | "live" | "pass_only" | "error";

export interface PriceAlertItem {
  id: number;
  exchange: string;
  inst: string;
  direction: Direction;
  target_px: number;
  mode: RepeatMode;
  cooldown_min: number;
  note: string;
  enabled: boolean;
  disabled_reason: "manual" | "triggered" | null;
  trigger_count: number;
  last_triggered_at: number | null;
  last_triggered_px: number | null;
  created_at: number;
  updated_at: number;
  current_px: number | null;
  current_px_at: number | null;
  distance_pct: number | null;
}

export interface TriggerHistoryItem {
  id: number;
  alert_id: number | null;
  exchange: string;
  inst: string;
  direction: Direction;
  target_px: number;
  triggered_px: number;
  note: string;
  triggered_at: number;
  delivered: number;
  failed: number;
  delivery_error: string | null;
}

export interface StreamStatus {
  status: StreamKind;
  insts: string[];
  error: string | null;
  updated_at: number;
}

export interface InstrumentSuggestion {
  exchange: string;
  inst: string;
  base: string;
  source: "position" | "history";
  mark: number | null;
}

export interface ExchangeOption {
  id: string;
  supports_mark_stream: boolean;
  has_account: boolean;
}

export interface PriceAlertsConfig {
  default_cooldown_min: number;
  max_history: number;
}

export interface PriceAlertsPayload {
  alerts: PriceAlertItem[];
  history: TriggerHistoryItem[];
  inst_streams: Record<string, StreamStatus>;
  streams: Record<string, StreamStatus>;
  suggestions: InstrumentSuggestion[];
  exchanges: ExchangeOption[];
  config: PriceAlertsConfig;
}

export const EXCHANGE_HINTS: Record<string, string> = {
  okx: "BTC-USDT-SWAP",
  binance: "BTCUSDT",
  bybit: "BTCUSDT",
  hyperliquid: "BTC",
  bitget: "BTCUSDT",
  gate: "BTC_USDT",
  deribit: "BTC-PERPETUAL",
  kraken: "PF_XBTUSD",
  coinbase: "BTC-USD",
  tastytrade: "SPY",
};

export function exchangeHint(exchange: string): string {
  return EXCHANGE_HINTS[exchange.toLowerCase()] ?? "BTCUSDT";
}

export function exchangeLabel(exchange: string): string {
  switch (exchange.toLowerCase()) {
    case "okx":
      return "OKX";
    case "binance":
      return "Binance";
    case "bybit":
      return "Bybit";
    case "hyperliquid":
      return "Hyperliquid";
    case "bitget":
      return "Bitget";
    case "gate":
      return "Gate";
    case "deribit":
      return "Deribit";
    case "kraken":
      return "Kraken";
    case "coinbase":
      return "Coinbase";
    case "tastytrade":
      return "tastytrade";
    default:
      return exchange.toUpperCase();
  }
}

/** Relative signed distance from current price to target price: `(target - current) / current`. */
export function distancePct(currentPx: number | null | undefined, targetPx: number): number | null {
  if (currentPx == null || !Number.isFinite(currentPx) || currentPx <= 0) return null;
  if (!Number.isFinite(targetPx) || targetPx <= 0) return null;
  return (targetPx - currentPx) / currentPx;
}

/** Suggest direction relative to current price: targets at or above current default to `above`. */
export function suggestDirection(currentPx: number | null | undefined, targetPx: number): Direction {
  if (currentPx == null || !Number.isFinite(currentPx) || currentPx <= 0) return "above";
  return targetPx >= currentPx ? "above" : "below";
}

/** Apply a percentage offset to a reference price and round to sensible significant digits. */
export function applyOffsetPct(currentPx: number, offsetPct: number): number {
  const raw = currentPx * (1 + offsetPct / 100);
  if (!Number.isFinite(raw) || raw <= 0) return currentPx;
  const abs = Math.abs(raw);
  const decimals = abs >= 1000 ? 1 : abs >= 100 ? 2 : abs >= 1 ? 4 : abs >= 0.01 ? 6 : 8;
  const factor = 10 ** decimals;
  return Math.round(raw * factor) / factor;
}

export function alertStatus(a: PriceAlertItem): "active" | "triggered" | "paused" {
  if (a.enabled) return "active";
  if (a.disabled_reason === "triggered") return "triggered";
  if (a.disabled_reason == null && a.mode === "once" && a.trigger_count > 0) return "triggered";
  return "paused";
}

export function filterAlerts(alerts: PriceAlertItem[], filter: AlertFilter): PriceAlertItem[] {
  if (filter === "all") return alerts;
  return alerts.filter((a) => alertStatus(a) === filter);
}

/** Format a raw decimal input cleanly without scientific notation. */
export function formatInputPrice(px: number): string {
  if (!Number.isFinite(px) || px <= 0) return "";
  const abs = Math.abs(px);
  const d = abs >= 1000 ? 2 : abs >= 1 ? 4 : abs >= 0.01 ? 6 : 8;
  return px.toFixed(d).replace(/\.?0+$/, "");
}

/** Expand the shortest round-trip decimal without rounding the stored target. */
export function losslessInputPrice(px: number): string {
  if (!Number.isFinite(px) || px <= 0) return "";
  const [mantissa, exponent] = String(px).split("e");
  if (!exponent) return mantissa;
  const digits = mantissa.replace(".", "");
  const point = 1 + Number(exponent);
  if (point <= 0) return "0." + "0".repeat(-point) + digits;
  return digits.padEnd(point, "0");
}
