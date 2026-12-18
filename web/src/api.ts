export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
    public details?: unknown,
  ) {
    super(message);
  }
}

export async function api<T>(method: string, path: string, body?: unknown): Promise<T> {
  const res = await fetch(`/api${path}`, {
    method,
    credentials: "same-origin",
    headers: body === undefined ? undefined : { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new ApiError(res.status, data.error ?? `HTTP ${res.status}`, data.details);
  return data as T;
}

export type Session = { setup_needed: boolean; logged_in: boolean };

export type Account = {
  id: number;
  exchange: "okx" | "binance";
  label: string;
  account_kind: string;
  ip_restricted: boolean | null;
  created_at: number;
  last_sync_at: number | null;
  sync_error: string | null;
  trades: number;
  syncing: boolean;
  history_running: boolean;
};

export type RuleSettings = {
  tz_offset_min: number;
  alert_lang: "en" | "zh";
  push_orders: boolean;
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
export const CHANNEL_FIELDS: Record<ChannelKind, string[]> = {
  telegram: ["bot_token", "chat_id"],
  discord: ["webhook_url"],
  wecom: ["webhook_url"],
  serverchan: ["send_key"],
  pushplus: ["token"],
  resend: ["api_key", "from", "to"],
  email: ["smtp_host", "smtp_port", "username", "password", "from", "to"],
};

/** Channel fields that are not secret, shown as plain text. */
export const PLAIN_FIELDS = new Set(["chat_id", "smtp_host", "smtp_port", "username", "from", "to"]);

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
};

export type AlertRow = { id: number; ts: number; rule: string; text: string };
