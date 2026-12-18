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
};

export type RuleSettings = {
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

export type ChannelKind = "telegram" | "discord" | "wecom" | "serverchan" | "pushplus";
export type Channel = { id: number; kind: ChannelKind; label: string; enabled: boolean };

/** Fields each channel kind needs, in the order the form shows them. */
export const CHANNEL_FIELDS: Record<ChannelKind, string[]> = {
  telegram: ["bot_token", "chat_id"],
  discord: ["webhook_url"],
  wecom: ["webhook_url"],
  serverchan: ["send_key"],
  pushplus: ["token"],
};

export function errorText(e: unknown): string {
  if (e instanceof ApiError) {
    const d = Array.isArray(e.details) ? `: ${e.details.join("; ")}` : "";
    return e.message + d;
  }
  return String(e);
}
