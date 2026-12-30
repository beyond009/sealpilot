// The demo build's stand-in for sealpilot.price-alerts's backend (gathered by web/src/demo/plugins.ts).
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { TRIPS } from "../../../web/src/demo/data";
import {
  distancePct,
  type Direction,
  type InstrumentSuggestion,
  type PriceAlertItem,
  type RepeatMode,
  type TriggerHistoryItem,
} from "./math";

const NOW = Date.now();
const MIN = 60_000;

const PRICES: Record<string, number> = {
  "okx:BTC-USDT-SWAP": 96_840.5,
  "okx:ETH-USDT-SWAP": 3_420.2,
  "binance:SOLUSDT": 218.6,
  "hyperliquid:BTC": 96_825.0,
};

let nextId = 4;
let alerts: PriceAlertItem[] = [
  {
    id: 1,
    exchange: "okx",
    inst: "BTC-USDT-SWAP",
    direction: "above",
    target_px: 100_000,
    mode: "once",
    cooldown_min: 60,
    note: "Breakout confirmation",
    enabled: true,
    disabled_reason: null,
    trigger_count: 0,
    last_triggered_at: null,
    last_triggered_px: null,
    created_at: NOW - 180 * MIN,
    updated_at: NOW - 180 * MIN,
    current_px: PRICES["okx:BTC-USDT-SWAP"],
    current_px_at: NOW,
    distance_pct: distancePct(PRICES["okx:BTC-USDT-SWAP"], 100_000),
  },
  {
    id: 2,
    exchange: "okx",
    inst: "ETH-USDT-SWAP",
    direction: "below",
    target_px: 3_300,
    mode: "repeat",
    cooldown_min: 30,
    note: "Support zone watch",
    enabled: true,
    disabled_reason: null,
    trigger_count: 1,
    last_triggered_at: NOW - 95 * MIN,
    last_triggered_px: 3_294.5,
    created_at: NOW - 480 * MIN,
    updated_at: NOW - 95 * MIN,
    current_px: PRICES["okx:ETH-USDT-SWAP"],
    current_px_at: NOW,
    distance_pct: distancePct(PRICES["okx:ETH-USDT-SWAP"], 3_300),
  },
  {
    id: 3,
    exchange: "binance",
    inst: "SOLUSDT",
    direction: "above",
    target_px: 215,
    mode: "once",
    cooldown_min: 60,
    note: "Trim partial position",
    enabled: false,
    disabled_reason: "triggered",
    trigger_count: 1,
    last_triggered_at: NOW - 42 * MIN,
    last_triggered_px: 215.4,
    created_at: NOW - 240 * MIN,
    updated_at: NOW - 42 * MIN,
    current_px: PRICES["binance:SOLUSDT"],
    current_px_at: NOW,
    distance_pct: distancePct(PRICES["binance:SOLUSDT"], 215),
  },
];

let history: TriggerHistoryItem[] = [
  {
    id: 1,
    alert_id: 3,
    exchange: "binance",
    inst: "SOLUSDT",
    direction: "above",
    target_px: 215,
    triggered_px: 215.4,
    note: "Trim partial position",
    triggered_at: NOW - 42 * MIN,
    delivered: 1,
    failed: 0,
    delivery_error: null,
  },
  {
    id: 2,
    alert_id: 2,
    exchange: "okx",
    inst: "ETH-USDT-SWAP",
    direction: "below",
    target_px: 3_300,
    triggered_px: 3_294.5,
    note: "Support zone watch",
    triggered_at: NOW - 95 * MIN,
    delivered: 1,
    failed: 0,
    delivery_error: null,
  },
];

function enrich(a: PriceAlertItem): PriceAlertItem {
  const px = PRICES[`${a.exchange}:${a.inst}`] ?? null;
  return {
    ...a,
    current_px: px,
    current_px_at: px != null ? Date.now() : null,
    distance_pct: distancePct(px, a.target_px),
  };
}

function buildSuggestions(): InstrumentSuggestion[] {
  const out: InstrumentSuggestion[] = [
    { exchange: "okx", inst: "BTC-USDT-SWAP", base: "BTC", source: "position", mark: PRICES["okx:BTC-USDT-SWAP"] },
    { exchange: "okx", inst: "ETH-USDT-SWAP", base: "ETH", source: "position", mark: PRICES["okx:ETH-USDT-SWAP"] },
  ];
  const seen = new Set(out.map((x) => `${x.exchange}:${x.inst}`));
  for (const t of TRIPS.slice(0, 20)) {
    const ex = t.account_id === 2 ? "binance" : "okx";
    const k = `${ex}:${t.inst}`;
    if (seen.has(k)) continue;
    seen.add(k);
    out.push({ exchange: ex, inst: t.inst, base: t.base, source: "history", mark: PRICES[k] ?? null });
  }
  return out;
}

const demo: PluginDemo = {
  route(key, _q, body) {
    if (key === "GET /alerts") {
      return {
        alerts: alerts.map(enrich),
        history,
        inst_streams: Object.fromEntries(
          alerts.filter((a) => a.enabled).map(({ exchange, inst }) => [
            `${exchange}:${inst}`,
            { status: exchange === "tastytrade" ? "pass_only" : "live", insts: [inst], error: null, updated_at: Date.now() },
          ]),
        ),
        streams: {
          okx: { status: "live", insts: ["BTC-USDT-SWAP", "ETH-USDT-SWAP"], error: null, updated_at: Date.now() },
        },
        suggestions: buildSuggestions(),
        exchanges: [
          { id: "okx", supports_mark_stream: true, has_account: true },
          { id: "binance", supports_mark_stream: true, has_account: true },
          { id: "bybit", supports_mark_stream: true, has_account: false },
          { id: "hyperliquid", supports_mark_stream: true, has_account: false },
          { id: "tastytrade", supports_mark_stream: false, has_account: false },
        ],
        config: { default_cooldown_min: 60, max_history: 200 },
      };
    }

    if (key === "POST /alerts") {
      const now = Date.now();
      const ex = String(body.exchange ?? "okx").trim().toLowerCase();
      const raw = String(body.inst ?? "").trim();
      const inst = ex === "hyperliquid" ? raw : raw.toUpperCase();
      const direction: Direction = body.direction === "below" ? "below" : "above";
      const target_px = Number(body.target_px ?? 0);
      const mode: RepeatMode = body.mode === "repeat" ? "repeat" : "once";
      const cooldown_min = Number(body.cooldown_min ?? 60);
      const note = String(body.note ?? "").trim();
      const created: PriceAlertItem = enrich({
        id: nextId++,
        exchange: ex,
        inst,
        direction,
        target_px,
        mode,
        cooldown_min,
        note,
        enabled: body.enabled !== false,
        disabled_reason: body.enabled === false ? "manual" : null,
        trigger_count: 0,
        last_triggered_at: null,
        last_triggered_px: null,
        created_at: now,
        updated_at: now,
        current_px: null,
        current_px_at: null,
        distance_pct: null,
      });
      alerts = [created, ...alerts];
      return created;
    }

    const putMatch = /^PUT \/alerts\/(\d+)$/.exec(key);
    if (putMatch) {
      const id = Number(putMatch[1]);
      const idx = alerts.findIndex((a) => a.id === id);
      if (idx === -1) return undefined;
      const cur = alerts[idx];
      const next: PriceAlertItem = enrich({
        ...cur,
        direction: body.direction === "below" ? "below" : body.direction === "above" ? "above" : cur.direction,
        target_px: body.target_px != null ? Number(body.target_px) : cur.target_px,
        mode: body.mode === "repeat" ? "repeat" : body.mode === "once" ? "once" : cur.mode,
        cooldown_min: body.cooldown_min != null ? Number(body.cooldown_min) : cur.cooldown_min,
        note: body.note != null ? String(body.note).trim() : cur.note,
        disabled_reason: body.enabled == null ? cur.disabled_reason : body.enabled ? null : "manual",
        enabled: body.enabled != null ? Boolean(body.enabled) : cur.enabled,
        updated_at: Date.now(),
      });
      alerts = alerts.map((a) => (a.id === id ? next : a));
      return next;
    }

    const delMatch = /^DELETE \/alerts\/(\d+)$/.exec(key);
    if (delMatch) {
      const id = Number(delMatch[1]);
      alerts = alerts.filter((a) => a.id !== id);
      return { ok: true };
    }

    if (key === "DELETE /history") {
      const deleted = history.length;
      history = [];
      return { deleted };
    }

    return undefined;
  },
};

export default demo;
