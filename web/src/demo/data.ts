// Made-up trading history for the public demo. Deterministic (seeded), so every visitor sees the
// same numbers; nothing here comes from a real account.
import type { Account, AlertRow, Dashboard, FillView, Group, LiveView, Summary, TripRow } from "../api";
import { alertText } from "../alertText";

function mulberry32(seed: number) {
  return () => {
    seed |= 0;
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
const rnd = mulberry32(20261218);
const pick = <T,>(xs: readonly T[]) => xs[Math.floor(rnd() * xs.length)];
const gauss = () => Math.sqrt(-2 * Math.log(rnd() + 1e-12)) * Math.cos(2 * Math.PI * rnd());

const H = 3_600_000;
const DAY = 24 * H;
/** The demo's "now": the last trade closes shortly before it. */
export const NOW = Date.UTC(2026, 11, 18, 9, 30);
const START = Date.UTC(2025, 2, 3);

/** `?keycheck=unsafe` (for screenshots): the Binance key gained trading permission at the last daily re-check. */
const UNSAFE_KEY = typeof location !== "undefined" && new URLSearchParams(location.search).get("keycheck") === "unsafe";

export const ACCOUNTS: Account[] = [
  { id: 1, exchange: "okx", label: "OKX main", account_kind: "okx", ip_restricted: true, created_at: START, last_sync_at: NOW - 12 * 60_000, sync_error: null, trades: 0, syncing: false, history_running: false,
    key_check: { state: "ok", checked_at: NOW - 5 * H, problems: [], error: null, error_at: null } },
  { id: 2, exchange: "binance", label: "Binance futures", account_kind: "binance_um", ip_restricted: true, created_at: START, last_sync_at: NOW - 9 * 60_000, sync_error: null, trades: 0, syncing: false, history_running: false,
    key_check: UNSAFE_KEY
      ? { state: "unsafe", checked_at: NOW - 5 * H, error: null, error_at: null,
          // As the server sends it: the English text for older clients, and the code the app translates.
          problems: ["the key has more than read permission (enableFutures); turn those off"],
          issues: [{ code: "extra_permissions", venue: "binance", detail: "enableFutures", text: "the key has more than read permission (enableFutures); turn those off" }] }
      : { state: "ok", checked_at: NOW - 5 * H, problems: [], error: null, error_at: null } },
  // Added recently (no closed trades in the demo yet); open positions show on the Live page.
  { id: 3, exchange: "bitget", label: "Bitget swing", account_kind: "bitget_uta", ip_restricted: true, created_at: NOW - 2 * DAY, last_sync_at: NOW - 7 * 60_000, sync_error: null, trades: 0, syncing: false, history_running: false,
    key_check: { state: "ok", checked_at: NOW - 5 * H, problems: [], error: null, error_at: null } },
  { id: 4, exchange: "deribit", label: "Deribit BTC", account_kind: "deribit", ip_restricted: true, created_at: NOW - DAY, last_sync_at: NOW - 4 * 60_000, sync_error: null, trades: 0, syncing: false, history_running: false,
    key_check: { state: "ok", checked_at: NOW - 5 * H, problems: [], error: null, error_at: null } },
  // Read-only keys on the two newer exchanges; they have no demo trades of their own.
  { id: 5, exchange: "coinbase", label: "Coinbase futures", account_kind: "coinbase", ip_restricted: null, created_at: NOW - 20 * DAY, last_sync_at: NOW - 14 * 60_000, sync_error: null, trades: 0, syncing: false, history_running: false,
    key_check: { state: "ok", checked_at: NOW - 5 * H, problems: [], error: null, error_at: null } },
  { id: 6, exchange: "kraken", label: "Kraken Futures", account_kind: "kraken", ip_restricted: true, created_at: NOW - 6 * DAY, last_sync_at: NOW - 11 * 60_000, sync_error: null, trades: 0, syncing: false, history_running: false,
    key_check: { state: "ok", checked_at: NOW - 5 * H, problems: [], error: null, error_at: null } },
  // A stock broker (Beta): shares, no leverage, no funding; trades in New York hours.
  { id: 7, exchange: "tastytrade", label: "tastytrade stocks", account_kind: "tastytrade", ip_restricted: null, created_at: NOW - 50 * DAY, last_sync_at: NOW - 8 * 60_000, sync_error: null, trades: 0, syncing: false, history_running: false,
    key_check: { state: "ok", checked_at: NOW - 5 * H, problems: [], error: null, error_at: null } },
];

/** The demo's stock account. */
export const STOCK_ACCOUNT = 7;

// Daily price paths per coin (a random walk with drift), so entries and exits look plausible.
const COINS: { base: string; start: number; vol: number; drift: number; weight: number }[] = [
  { base: "BTC", start: 86_000, vol: 0.026, drift: 0.0006, weight: 6 },
  { base: "ETH", start: 2_150, vol: 0.034, drift: 0.0008, weight: 4 },
  { base: "SOL", start: 140, vol: 0.045, drift: 0.0005, weight: 3 },
  { base: "DOGE", start: 0.19, vol: 0.055, drift: 0.0002, weight: 2 },
  { base: "SUI", start: 2.6, vol: 0.06, drift: 0.0004, weight: 2 },
  { base: "LINK", start: 14.5, vol: 0.045, drift: 0.0003, weight: 1 },
  { base: "AVAX", start: 21, vol: 0.05, drift: -0.0002, weight: 1 },
  { base: "PEPE", start: 0.0000085, vol: 0.07, drift: 0.0001, weight: 1 },
];
const days = Math.ceil((NOW - START) / DAY) + 2;
const PATH: Record<string, number[]> = {};
for (const c of COINS) {
  const p = [c.start];
  for (let i = 1; i < days; i++) p.push(p[i - 1] * Math.exp(c.drift + c.vol * gauss()));
  PATH[c.base] = p;
}
/** Price of a coin at a moment: the daily path, interpolated, with a little intraday noise. */
export function priceAt(base: string, ms: number, noise = true): number {
  const p = PATH[base] ?? PATH.BTC;
  const x = Math.max(0, Math.min(p.length - 1.001, (ms - START) / DAY));
  const i = Math.floor(x);
  const v = p[i] + (p[i + 1] - p[i]) * (x - i);
  return noise ? v * (1 + 0.004 * Math.sin(ms / 3.7e6) + 0.002 * Math.sin(ms / 1.1e6)) : v;
}
const weighted = COINS.flatMap((c) => Array(c.weight).fill(c.base) as string[]);

function instOf(account: number, base: string) {
  return account === 1 ? `${base}-USDT-SWAP` : `${base === "PEPE" ? "1000PEPE" : base}USDT`;
}

function round(v: number, d = 2) {
  const m = 10 ** d;
  return Math.round(v * m) / m;
}

// ---------------------------------------------------------------- trades
export const TRIPS: TripRow[] = [];
{
  let t = START + 6 * H;
  let lastWin = false;
  let seq = 0;
  while (t < NOW - 6 * H) {
    t += (6 + rnd() * 46) * H;
    if (t >= NOW - 6 * H) break;
    const account = rnd() < 0.55 ? 1 : 2;
    const base = pick(weighted);
    const dir: "long" | "short" = rnd() < 0.7 ? "long" : "short";
    // Holding time: mostly hours, sometimes days.
    const holdH = Math.min(24 * 9, Math.exp(gauss() * 1.3 + 1.4));
    const opened = t;
    const closed = Math.min(NOW - H, opened + holdH * H);
    const entry = priceAt(base, opened);
    const lev = pick([3, 5, 5, 10, 10, 20]);
    const winRush = lastWin && rnd() < 0.35;
    let notional = (1500 + rnd() * 9000) * (winRush ? 1.8 : 1);
    // Outcome: a small edge in most trades, a fat left tail from the ones that broke rules.
    const crowded = rnd() < 0.1;
    const pastLimit = rnd() < 0.05;
    let move = 0.0075 * gauss() + 0.005;
    // Trades opened against your own rules do worse on average.
    if (crowded || pastLimit || winRush) move -= 0.007;
    const longHold = holdH > 48;
    const addLoser = rnd() < 0.22;
    const bigLoss = rnd() < (longHold ? 0.24 : 0.025) + (addLoser ? 0.1 : 0);
    if (bigLoss) move = -(0.02 + rnd() * 0.04);
    const liquidated = bigLoss && lev >= 20 && rnd() < 0.5;
    if (liquidated) move = -0.9 / lev;
    if (addLoser) notional *= 1.6;
    const exit = entry * (1 + (dir === "long" ? move : -move));
    const gross = notional * move;
    const fee = -notional * 0.0004 * 2 * (addLoser ? 1.5 : 1);
    const funding = round(-notional * 0.0001 * (holdH / 8) * (rnd() < 0.7 ? 1 : -1), 2);
    const net = round(gross + fee + funding, 2);
    const rules: string[] = [];
    if (net < -50) rules.push("loss_cap");
    if (longHold) rules.push("long_hold");
    if (addLoser && move < 0) rules.push("add_loser");
    if (crowded) rules.push("crowded");
    if (winRush) rules.push("win_rush");
    if (pastLimit) rules.push("daily_limit");
    if (liquidated) rules.push("liquidation");
    const orders = 2 + Math.floor(rnd() * 5) + (addLoser ? 3 : 0);
    const adds = Math.max(0, orders - 2);
    TRIPS.push({
      account_id: account,
      key: `demo-${++seq}`,
      inst: instOf(account, base),
      base,
      dir,
      opened_ms: Math.round(opened),
      closed_ms: Math.round(closed),
      entry_px: entry,
      exit_px: exit,
      max_qty: notional / entry,
      notional: round(notional, 0),
      gross: round(gross, 2),
      fee: round(fee, 2),
      funding,
      net,
      liquidated,
      carried: false,
      leverage: lev,
      adds,
      adds_loser: addLoser && move < 0 ? Math.max(1, adds - 1) : 0,
      orders,
      taker_share: round(0.4 + rnd() * 0.5, 2),
      rules,
    });
    lastWin = net > 0;
  }
  // A few stock trades (their own random numbers, so the crypto trades above stay as they were): opened and closed
  // between 14:30 and 21:00 UTC (the New York session), on weekdays, some held overnight. In November, so the newest
  // trades (and the screens the visual baselines keep) are the crypto ones as before.
  const sr = mulberry32(20261219);
  const STOCKS: [string, number][] = [["AAPL", 270], ["NVDA", 190], ["SPY", 670], ["TSLA", 430], ["MSFT", 505]];
  let day = Date.UTC(2026, 10, 2);
  let n = 0;
  while (day < Date.UTC(2026, 10, 24) && n < 8) {
    day += DAY;
    const wd = new Date(day).getUTCDay();
    if (wd === 0 || wd === 6 || sr() < 0.35) continue;
    const [sym, ref] = STOCKS[Math.floor(sr() * STOCKS.length)];
    const dir: "long" | "short" = sr() < 0.8 ? "long" : "short";
    const opened = day + 14.5 * H + Math.floor(sr() * 300) * 60_000;
    // Most close the same session; some the next one (the hold then includes the night).
    const overnight = sr() < 0.3;
    const closed = overnight ? day + DAY + 15 * H + Math.floor(sr() * 300) * 60_000 : Math.min(day + 20.9 * H, opened + (0.5 + sr() * 4) * H);
    const shares = [10, 20, 25, 50, 100][Math.floor(sr() * 5)];
    const entry = round(ref * (1 + 0.03 * (sr() - 0.5)), 2);
    const move = 0.012 * Math.sqrt(-2 * Math.log(sr() + 1e-12)) * Math.cos(2 * Math.PI * sr()) + 0.002;
    const exit = round(entry * (1 + (dir === "long" ? move : -move)), 2);
    const gross = round((dir === "long" ? exit - entry : entry - exit) * shares, 2);
    // Regulatory and clearing fees only: stock trades carry no commission at the broker.
    const fee = round(-(0.08 + 0.000028 * exit * shares) - 0.08, 2);
    const net = round(gross + fee, 2);
    const rules: string[] = [];
    if (net < -50) rules.push("loss_cap");
    TRIPS.push({
      account_id: STOCK_ACCOUNT,
      key: `demo-stock-${++n}`,
      inst: sym,
      base: sym,
      dir,
      opened_ms: opened,
      closed_ms: closed,
      entry_px: entry,
      exit_px: exit,
      max_qty: shares,
      notional: round(entry * shares, 0),
      gross,
      fee,
      funding: 0,
      net,
      liquidated: false,
      carried: false,
      leverage: null,
      adds: 0,
      adds_loser: 0,
      orders: 2,
      taker_share: 1,
      rules,
    });
  }
  TRIPS.sort((a, b) => b.closed_ms - a.closed_ms);
  for (const a of ACCOUNTS) a.trades = TRIPS.filter((x) => x.account_id === a.id).length;
}

// ---------------------------------------------------------------- dashboard
function summarize(rows: TripRow[]): Summary {
  const wins = rows.filter((r) => r.net > 0);
  const losses = rows.filter((r) => r.net <= 0);
  const sum = (xs: TripRow[], f: (r: TripRow) => number) => xs.reduce((s, r) => s + f(r), 0);
  const won = sum(wins, (r) => r.net);
  const lost = -sum(losses, (r) => r.net);
  const net = sum(rows, (r) => r.net);
  return {
    n: rows.length,
    wins: wins.length,
    win_rate: rows.length ? wins.length / rows.length : 0,
    net: round(net),
    gross: round(sum(rows, (r) => r.gross)),
    fee: round(sum(rows, (r) => r.fee)),
    funding: round(sum(rows, (r) => r.funding)),
    avg_win: wins.length ? round(won / wins.length) : 0,
    avg_loss: losses.length ? round(-lost / losses.length) : 0,
    profit_factor: lost > 0 ? round(won / lost) : null,
    expectancy: rows.length ? round(net / rows.length) : 0,
  };
}
const group = (rows: TripRow[], keyOf: (r: TripRow) => string): Group[] => {
  const m = new Map<string, TripRow[]>();
  for (const r of rows) m.set(keyOf(r), [...(m.get(keyOf(r)) ?? []), r]);
  return [...m.entries()].map(([key, rs]) => ({ key, ...summarize(rs) }));
};
const HOLD = ["<30m", "30m-2h", "2h-12h", "12h-48h", ">48h"];
const holdKey = (r: TripRow) => {
  const h = (r.closed_ms - r.opened_ms) / H;
  return h < 0.5 ? HOLD[0] : h < 2 ? HOLD[1] : h < 12 ? HOLD[2] : h < 48 ? HOLD[3] : HOLD[4];
};
const ym = (ms: number) => {
  const d = new Date(ms);
  return `${d.getUTCFullYear()}-${String(d.getUTCMonth() + 1).padStart(2, "0")}`;
};

export function filterTrips(q: URLSearchParams): TripRow[] {
  const account = q.get("account");
  const from = q.get("from");
  return TRIPS.filter((r) => (!account || r.account_id === Number(account)) && (!from || r.closed_ms >= Number(from)));
}

export function dashboard(rows: TripRow[]): Dashboard {
  const asc = [...rows].sort((a, b) => a.closed_ms - b.closed_ms);
  let eq = 0;
  let peak = 0;
  let dd = 0;
  const equity: [number, number][] = asc.map((r) => {
    eq += r.net;
    peak = Math.max(peak, eq);
    dd = Math.max(dd, peak - eq);
    return [r.closed_ms, round(eq)];
  });
  const losers = [...rows].sort((a, b) => a.net - b.net).filter((r) => r.net < 0);
  const top = losers.slice(0, 10);
  const totalLost = -losers.reduce((s, r) => s + r.net, 0);
  const topLost = -top.reduce((s, r) => s + r.net, 0);
  const topKeys = new Set(top.map((r) => r.key));
  const ruleIds = ["loss_cap", "long_hold", "add_loser", "crowded", "win_rush", "daily_limit", "liquidation", "off_list"];
  const yearly = group(asc, (r) => String(new Date(r.closed_ms).getUTCFullYear()));
  return {
    summary: summarize(rows),
    first_ms: asc[0]?.opened_ms ?? null,
    last_ms: asc[asc.length - 1]?.closed_ms ?? null,
    top_k: top.length,
    without_top: summarize(rows.filter((r) => !topKeys.has(r.key))),
    top_loss_share: totalLost ? round(topLost / totalLost, 4) : 0,
    equity,
    max_drawdown: round(dd),
    monthly: group(asc, (r) => ym(r.closed_ms)),
    yearly,
    hold: HOLD.map((k) => ({ key: k, ...summarize(rows.filter((r) => holdKey(r) === k)) })),
    instruments: group(rows, (r) => r.base).sort((a, b) => a.net - b.net),
    directions: ["long", "short"].map((k) => ({ key: k, ...summarize(rows.filter((r) => r.dir === k)) })),
    rules: ruleIds.map((rule) => {
      const rs = rows.filter((r) => r.rules.includes(rule));
      return { rule, n: rs.length, net: round(rs.reduce((s, r) => s + r.net, 0)) };
    }),
    clean: summarize(rows.filter((r) => r.rules.length === 0)),
    broken: summarize(rows.filter((r) => r.rules.length > 0)),
    taker_share: 0.63,
    top_losses: top,
  };
}

// ---------------------------------------------------------------- one trade: fills and candles
export function fillsOf(trip: TripRow): FillView[] {
  const n = Math.max(2, trip.orders ?? 2);
  const out: FillView[] = [];
  const opens = n - 1;
  for (let i = 0; i < opens; i++) {
    const ts = trip.opened_ms + ((trip.closed_ms - trip.opened_ms) * 0.6 * i) / Math.max(1, opens);
    const px = i === 0 ? trip.entry_px : priceAt(trip.base, ts);
    const qty = trip.max_qty / opens;
    out.push({ ts, time: new Date(ts).toISOString().slice(0, 16).replace("T", " "), side: trip.dir === "long" ? "buy" : "sell", pos_side: trip.dir, px, qty, fee_usd: -(px * qty * 0.0005), realized_usd: 0, maker: i > 0 });
  }
  out.push({ ts: trip.closed_ms, time: new Date(trip.closed_ms).toISOString().slice(0, 16).replace("T", " "), side: trip.dir === "long" ? "sell" : "buy", pos_side: trip.dir, px: trip.exit_px, qty: trip.max_qty, fee_usd: trip.fee / 2, realized_usd: trip.gross, maker: false });
  return out;
}

/** Candles around a trade: a bridge from the path through entry and exit, with plausible wicks. */
export function candles(base: string, inst: string, from: number, to: number, entry: number, exit: number) {
  const span = Math.max(60_000, to - from);
  const bars = [60_000, 180_000, 300_000, 900_000, 1_800_000, H, 2 * H, 4 * H, 6 * H, 12 * H, DAY];
  const total = (span * 100) / 45;
  const bar = bars.find((b) => total / b <= 220) ?? DAY;
  const pad = Math.max((total - span) / 2, bar * 20);
  const start = Math.floor((from - pad) / bar) * bar;
  const end = Math.min(to + pad, NOW);
  const r = mulberry32(Math.floor(from / 1000) ^ base.length);
  const rows: [number, number, number, number, number, number][] = [];
  let px = priceAt(base, start);
  for (let ts = start; ts <= end; ts += bar) {
    // Pull towards the entry before the trade, towards the exit during it, free afterwards.
    const target = ts < from ? entry : ts < to ? entry + ((exit - entry) * (ts - from)) / span : priceAt(base, ts);
    const step = (target - px) * (ts < to ? 0.18 : 0.04) + px * 0.0035 * (Math.sqrt(-2 * Math.log(r() + 1e-12)) * Math.cos(2 * Math.PI * r()));
    const open = px;
    const close = px + step;
    const high = Math.max(open, close) * (1 + 0.0025 * r());
    const low = Math.min(open, close) * (1 - 0.0025 * r());
    rows.push([ts, open, high, low, close, 100 + 900 * r()]);
    px = close;
  }
  return { source: "demo", inst, bar_ms: bar, rows };
}

// ---------------------------------------------------------------- live
export function liveView(): LiveView {
  const ts = Date.now();
  // A small drift with the clock, so the live page's prices and PnL move between refreshes as they would.
  const drift = (k: number) => 1 + 0.0012 * Math.sin(ts / 9000 + k);
  const btc = priceAt("BTC", NOW) * drift(0);
  const sol = priceAt("SOL", NOW) * drift(2);
  const eth = priceAt("ETH", NOW) * drift(4);
  // A Deribit call option: priced in USD (Deribit quotes it in BTC), read-only in Live.
  const call = round(btc * 0.031, 1);
  return {
    ts,
    day_start: ts - 9 * H,
    day_pnl: {
      "1": round(42.6 + 6 * Math.sin(ts / 9000)),
      "2": round(-71.3 + 5 * Math.sin(ts / 9000 + 2)),
      "3": round(18.4 + 3 * Math.sin(ts / 9000 + 4)),
      "4": round(-12.9 + 4 * Math.sin(ts / 9000 + 1)),
      "5": round(9.7 + 2 * Math.sin(ts / 9000 + 3)),
      "6": round(-4.1 + 2 * Math.sin(ts / 9000 + 5)),
      "7": 0,
    },
    daily_limit: 150,
    max_loss: 50,
    trips: [
      { key: "live-1", account: 1, inst: "BTC-USDT-SWAP", base: "BTC", dir: "long", opened_ms: ts - 5.2 * H, entry: btc * 0.994, mark: btc, qty: 0.08, upl: round(btc * 0.08 * 0.006), notional: round(btc * 0.08), stop_frac: 1, stop_loss: 38 },
      { key: "live-2", account: 2, inst: "SOLUSDT", base: "SOL", dir: "short", opened_ms: ts - 26 * H, entry: sol * 0.985, mark: sol, qty: 30, upl: round(-sol * 30 * 0.015), notional: round(sol * 30), stop_frac: 0, stop_loss: 0 },
      { key: "live-3", account: 3, inst: "ETHUSDT", base: "ETH", dir: "long", opened_ms: ts - 3.1 * H, entry: eth * 0.996, mark: eth, qty: 1.2, upl: round(eth * 1.2 * 0.004), notional: round(eth * 1.2), stop_frac: 1, stop_loss: round(eth * 1.2 * 0.016) },
      { key: "live-4", account: 4, inst: "BTC-PERPETUAL", base: "BTC", dir: "short", opened_ms: ts - 7.5 * H, entry: btc * 1.003, mark: btc, qty: round(5000 / btc, 4), upl: round(5000 * 0.003), notional: 5000, stop_frac: 1, stop_loss: round(5000 * 0.012) },
      { key: "live-5", account: 4, inst: "BTC-26DEC26-100000-C", base: "BTC", dir: "long", opened_ms: ts - 30 * H, entry: round(call * 1.12, 1), mark: call, qty: 0.5, upl: round((call - call * 1.12) * 0.5), notional: round(btc * 0.5), stop_frac: 0, stop_loss: 0 },
      { key: "live-6", account: 5, inst: "ET-26DEC26-CDE", base: "ETH", dir: "long", opened_ms: ts - 9.4 * H, entry: eth * 0.992, mark: eth, qty: 0.5, upl: round(eth * 0.5 * 0.008), notional: round(eth * 0.5), stop_frac: 1, stop_loss: round(eth * 0.5 * 0.02) },
      { key: "live-7", account: 6, inst: "PF_SOLUSD", base: "SOL", dir: "long", opened_ms: ts - 2.4 * H, entry: sol * 1.004, mark: sol, qty: 12, upl: round(-sol * 12 * 0.004), notional: round(sol * 12), stop_frac: 1, stop_loss: round(sol * 12 * 0.025) },
      // 100 shares held for a few sessions, with a stop under the entry.
      { key: "live-8", account: STOCK_ACCOUNT, inst: "AAPL", base: "AAPL", dir: "long", opened_ms: ts - 70 * H, entry: 282.4, mark: 285.3, qty: 100, upl: 290, notional: 28530, stop_frac: 1, stop_loss: 740 },
    ],
    orders: [
      { account: 1, inst: "BTC-USDT-SWAP", side: "sell", dir: "long", px: round(btc * 0.988, 1), qty: 0.08, kind: "stop", reduce_only: true, id: "o1" },
      { account: 1, inst: "BTC-USDT-SWAP", side: "sell", dir: "long", px: round(btc * 1.02, 1), qty: 0.04, kind: "limit", reduce_only: true, id: "o2" },
      { account: 2, inst: "SOLUSDT", side: "sell", dir: "short", px: round(sol * 1.01, 2), qty: 15, kind: "limit", reduce_only: false, id: "o3" },
      { account: STOCK_ACCOUNT, inst: "AAPL", side: "sell", dir: "long", px: 275, qty: 100, kind: "stop", reduce_only: true, id: "o4" },
    ],
    failed: {},
    streams: { "1": true, "2": true, "3": true, "4": true, "5": true, "6": true, "7": false },
    // The stock account has no private stream: it is read every minute.
    polled: [STOCK_ACCOUNT],
  };
}

/** A made-up alert as the server stores it: the message key and parameters, and the text as sent (English). */
function alert(id: number, ts: number, rule: string, msg_key: string, params: Record<string, unknown>, advice: string | null): AlertRow {
  return { id, ts, rule, msg_key, params, advice, text: alertText(msg_key, params, "en") ?? "" };
}
const SOL_SHORT = { account: "Binance futures", inst: "SOLUSDT", base: "SOL", dir: "short", qty: 30, entry: 182.6, upl: -82.2 };

export const ALERTS: AlertRow[] = [
  alert(6, NOW - 0.4 * H, "no_stop", "no_stop", { pos: SOL_SHORT, covered: 0, age_ms: 26 * H }, "You held this short through two higher highs. Put the stop above yesterday's high (about 1.5% away), or cut half now."),
  alert(5, NOW - 3 * H, "add_loser", "add_loser", { pos: SOL_SHORT, from: 20, to: 30, upl_before: -41.5 }, null),
  alert(4, NOW - 21 * H, "win_rush", "win_rush", { pos: { account: "OKX main", inst: "BTC-USDT-SWAP", base: "BTC", dir: "long", qty: 0.12, entry: 97350, upl: 0 }, after_ms: 12 * 60_000, size: 11682, win_size: 5560 }, "Your trades right after a win have lost money on average. Size back to normal before the next entry."),
  alert(3, NOW - 2.2 * DAY, "long_hold", "long_hold", { pos: { account: "OKX main", inst: "ETH-USDT-SWAP", base: "ETH", dir: "long", qty: 1.5, entry: 3412.5, upl: 38.4 }, age_ms: 49 * H, limit_h: 48 }, null),
  alert(2, NOW - 4 * DAY, "loss_cap", "loss_cap", { trip: { account: "Binance futures", inst: "DOGEUSDT", dir: "long", held_ms: 5.2 * H }, pnl: -84, limit: 50 }, null),
  alert(1, NOW - 6 * DAY, "daily_limit", "daily_limit", { day_pnl: -152, limit: 150 }, null),
];

/** Whether the demo's iPhone Health is connected (the AI page's Health card turns it off and on). */
export const HEALTH = { on: true };

/** iPhone Health: a week of made-up mornings. */
export function demoHealth() {
  const today = Math.floor(Date.now() / 86_400_000);
  const sleep = [372, 445, 318, 468, 401, 289, 430];
  const days = sleep.map((m, i) => ({
    day: today - i,
    date: new Date((today - i) * 86_400_000).toISOString().slice(0, 10),
    ts: (today - i) * 86_400_000 + 8.5 * 3_600_000,
    sleep_min: m,
    hrv_ms: [38, 52, 31, 55, 47, 29, 50][i],
    resting_hr: [61, 56, 64, 55, 57, 66, 56][i],
    steps: [8412, 10230, 4120, 12011, 7310, 3302, 9876][i],
  }));
  return HEALTH.on
    ? {
        token_set: true,
        last_at: days[0].ts,
        last_raw: '{"sleep":"1 hr 32 min\\n2 hr 6 min\\n2 hr 34 min","hrv":"38 ms","resting_hr":"61 count/min","steps":"8,412"}',
        last_parsed: { day: days[0].date, sleep_min: 372, hrv_ms: 38, resting_hr: 61, steps: 8412, dropped: [] },
        days,
        app_url: null,
      }
    : { token_set: false, last_at: null, last_raw: null, last_parsed: null, days: [], app_url: null };
}
