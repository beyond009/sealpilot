export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
    public details?: unknown,
    /** Key-check problems with their codes (a refused new key), next to the English `details`. */
    public issues?: KeyIssue[],
  ) {
    super(message);
  }
}

export async function api<T>(method: string, path: string, body?: unknown): Promise<T> {
  let res: Response;
  try {
    res = await fetch(`/api${path}`, {
      method,
      credentials: "same-origin",
      headers: body === undefined ? undefined : { "content-type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    // No network and no service worker to answer: the same error the worker gives.
    throw new OfflineError(null);
  }
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    // The service worker's "no network" answer (pwa/sw.ts): changes are not possible until the server is back.
    if (res.status === 503 && data.offline === true) throw new OfflineError(typeof data.cached_at === "number" && data.cached_at > 0 ? data.cached_at : null);
    throw new ApiError(res.status, data.error ?? `HTTP ${res.status}`, data.details, Array.isArray(data.issues) ? data.issues : undefined);
  }
  return data as T;
}

/** The server could not be reached; `cachedAt`: the newest answer kept on this device for the offline view. */
export class OfflineError extends ApiError {
  constructor(public cachedAt: number | null) {
    super(503, offlineText());
  }
}

/** In the page's language (read from <html lang>, which the app keeps in step with its own). */
function offlineText(): string {
  return typeof document !== "undefined" && document.documentElement.lang.startsWith("zh")
    ? "离线：网络恢复前只能查看，无法修改。"
    : "Offline: read-only until the connection is back.";
}

/** `source_url`: where network users get the source of the running version (AGPL-3.0; see source.ts). */
export type Session = { setup_needed: boolean; logged_in: boolean; source_url?: string };

export type Account = {
  id: number;
  /** other: accounts made by a file import (account_kind "manual"). */
  exchange: "okx" | "binance" | "bybit" | "gate" | "hyperliquid" | "bitget" | "deribit" | "coinbase" | "kraken" | "tastytrade" | "other";
  label: string;
  account_kind: string;
  ip_restricted: boolean | null;
  created_at: number;
  last_sync_at: number | null;
  sync_error: string | null;
  trades: number;
  /** The account has no trade history to sync (imported history, Binance spot); absent otherwise. */
  no_sync?: boolean;
  syncing: boolean;
  history_running: boolean;
  /** The last re-check of the key's permissions; absent until one has run (the key was read-only when added). */
  key_check?: KeyCheck | null;
};

/** ok: still read-only; unsafe: the key can now trade or withdraw; invalid: the exchange rejects it. */
export type KeyState = "ok" | "unsafe" | "invalid";

export type KeyCheck = {
  state: KeyState;
  /** When the exchange last answered a check. */
  checked_at: number | null;
  /** The exchange's reasons (permissions), for unsafe and invalid, in English (older servers send only these). */
  problems: string[];
  /** The same reasons with their codes, translated by the app (KeyCheck.tsx, issueText). */
  issues?: KeyIssue[];
  /** The last check that got no answer: network, rate_limited, server_error, clock, restricted, timeout, … */
  error: string | null;
  error_at: number | null;
};

/** One key-check problem: a code the app translates, the venue whose advice applies, the exchange's own words
 * (shown as is), and the English text, shown for a code this version does not know (or "" code: text only). */
export type KeyIssue = { code: string; venue?: string; detail?: string | null; text: string };

export type RuleSettings = {
  tz_offset_min: number;
  /** IANA zone the day follows; null = the fixed offset. */
  tz_name: string | null;
  /** "default": UTC, the browser has not been asked yet; "browser": follows it; "manual": set by hand. */
  tz_source: "default" | "browser" | "manual";
  alert_lang: "en" | "zh";
  push_orders: boolean;
  note_prompts: boolean;
  daily_report: boolean;
  report_at: string;
  max_loss_usd: number;
  max_open_risk_mult: number;
  max_hold_hours: number;
  cooldown_after_win_min: number;
  daily_loss_limit_usd: number;
  max_same_direction: number;
  watchlist: string[];
  no_stop_grace_min: number;
  remind_min: number;
  enabled: Record<string, boolean>;
};

export type ChannelKind = "telegram" | "discord" | "wecom" | "serverchan" | "pushplus" | "email" | "resend";
export type Channel = { id: number; kind: ChannelKind; label: string; enabled: boolean };

/** Fields each channel kind needs, in the order the form shows them. */

export function errorText(e: unknown): string {
  if (e instanceof ApiError) {
    const d = Array.isArray(e.details) ? `: ${e.details.join("; ")}` : "";
    return e.message + d;
  }
  return String(e);
}

export type Summary = {
  n: number;
  wins: number;
  win_rate: number;
  net: number;
  gross: number;
  fee: number;
  funding: number;
  avg_win: number;
  avg_loss: number;
  profit_factor: number | null;
  expectancy: number;
};

export type Group = Summary & { key: string };

export type TripRow = {
  account_id: number;
  key: string;
  inst: string;
  base: string;
  dir: "long" | "short";
  opened_ms: number;
  closed_ms: number;
  entry_px: number;
  exit_px: number;
  max_qty: number;
  notional: number;
  gross: number;
  fee: number;
  funding: number;
  net: number;
  liquidated: boolean;
  carried: boolean;
  leverage: number | null;
  adds: number | null;
  adds_loser: number | null;
  orders: number | null;
  taker_share: number | null;
  rules: string[];
};

export type Dashboard = {
  summary: Summary;
  first_ms: number | null;
  last_ms: number | null;
  top_k: number;
  without_top: Summary;
  top_loss_share: number;
  equity: [number, number][];
  max_drawdown: number;
  monthly: Group[];
  yearly: Group[];
  hold: Group[];
  instruments: Group[];
  directions: Group[];
  rules: { rule: string; n: number; net: number }[];
  clean: Summary;
  broken: Summary;
  taker_share: number | null;
  top_losses: TripRow[];
};

export type HistoryJob = {
  kind: string;
  start_ms: number;
  end_ms: number;
  status: string;
  rows: number | null;
  message: string | null;
  requested_at: number;
};

export type LiveTrip = {
  key: string;
  account: number;
  inst: string;
  base: string;
  dir: "long" | "short";
  opened_ms: number;
  entry: number;
  mark: number;
  qty: number;
  upl: number;
  notional: number;
  stop_frac: number;
  stop_loss: number;
};

export type LiveOrder = {
  account: number;
  inst: string;
  side: string;
  dir: "long" | "short" | null;
  px: number;
  qty: number;
  kind: string;
  reduce_only: boolean;
  id: string;
};

export type LiveView = {
  ts: number;
  day_start: number;
  day_pnl: Record<string, number>;
  daily_limit: number;
  max_loss: number;
  trips: LiveTrip[];
  orders: LiveOrder[];
  failed: Record<string, string>;
  streams: Record<string, boolean>;
  /** Accounts read every minute only: their exchange has no private stream (absent from older servers). */
  polled?: number[];
};

// `text` as it was sent; `msg_key` + `params` (rule.broken's message key) let the page render it in its own language.
export type AlertRow = { id: number; ts: number; rule: string; text: string; advice?: string | null; msg_key?: string | null; params?: Record<string, unknown> | null };

export type MarkDelta = { key: string; mark: number; upl: number; notional: number };
export type TripRisk = { stop_px?: number; liq_px?: number };
export type LiveStreamMsg =
  | { type: "snapshot"; view: LiveView; risk?: Record<string, TripRisk> }
  | { type: "marks"; ts: number; updates: MarkDelta[] }
  | { type: "alert"; alert: AlertRow };

export type AiProtocol = "openai" | "anthropic" | "gemini";
export type AiFeatures = { ask: boolean; rule_coach: boolean; precedent: boolean; mind: boolean; trade_review: boolean; daily_note: boolean; weekly_review: boolean; alert_advice: boolean };
export type AiSettings = {
  enabled: boolean;
  preset: string;
  protocol: AiProtocol;
  base_url: string;
  model: string;
  max_tokens: number;
  features: AiFeatures;
  weekly_day: number;
  daily_limit: number;
  alert_hourly_limit: number;
  timeout_s: number;
};
export type AiUsageRow = { feature: string; requests: number; input_tokens: number; output_tokens: number };
export type AiView = {
  settings: AiSettings;
  key_set: boolean;
  key_origin: string | null;
  usage: { today_requests: number; last_30_days: AiUsageRow[] };
};
export type ChatTurn = { role: "user" | "assistant"; content: string };
export type AiAnswer = { text: string; tools_used: string[]; usage: { input: number; output: number }; requests: number; truncated: boolean };
export type AiNote = { text: string; model: string; created_at: number };
export type FillView = { ts: number; time: string; side: string; pos_side: string; px: number; qty: number; fee_usd: number; realized_usd: number; maker: boolean };
