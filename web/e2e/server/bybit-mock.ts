// The mock exchange of the server target: a few Bybit V5 endpoints, answered from the shapes the adapter reads
// (crates/exchange/src/bybit.rs). The server talks to it only when built with the test-only `e2e-mock` feature
// and started with SEALPILOT_E2E_EXCHANGE_URL (see global-setup.ts); release builds have no such switch.
//
// One account's world: a key that is read-only (any key) or not (UNSAFE_KEY), a closed ETHUSDT trip and the
// opening fill of a BTCUSDT long that is still open, with no stop.
import type { IncomingMessage } from "node:http";

/** A key the mock reports as able to trade. */
export const UNSAFE_KEY = "e2e-unsafe-key";

const HOUR = 3_600_000;
/** Fixed when the mock starts, so every answer agrees. */
const NOW = Date.now();
const BTC_OPENED = NOW - 2 * HOUR;

/** Transaction-log rows (`type` TRADE): what a history sync turns into fills and one closed trip. */
export const FILLS = [
  { id: "1", symbol: "ETHUSDT", side: "Buy", qty: "1", tradePrice: "3000", fee: "1.5", cashFlow: "0", t: NOW - 72 * HOUR, tradeId: "e2e-t1", orderId: "e2e-o1" },
  { id: "2", symbol: "ETHUSDT", side: "Sell", qty: "1", tradePrice: "3100", fee: "1.55", cashFlow: "100", t: NOW - 70 * HOUR, tradeId: "e2e-t2", orderId: "e2e-o2" },
  { id: "3", symbol: "BTCUSDT", side: "Buy", qty: "0.1", tradePrice: "60000", fee: "3", cashFlow: "0", t: BTC_OPENED, tradeId: "e2e-t3", orderId: "e2e-o3" },
].map((f) => ({
  id: f.id,
  symbol: f.symbol,
  category: "linear",
  type: "TRADE",
  side: f.side,
  qty: f.qty,
  tradePrice: f.tradePrice,
  fee: f.fee,
  cashFlow: f.cashFlow,
  funding: "0",
  change: String(Number(f.cashFlow) - Number(f.fee)),
  transactionTime: String(f.t),
  tradeId: f.tradeId,
  orderId: f.orderId,
}));

const POSITION = {
  symbol: "BTCUSDT",
  side: "Buy",
  size: "0.1",
  avgPrice: "60000",
  markPrice: "60500",
  unrealisedPnl: "50",
  positionValue: "6050",
  leverage: "5",
  liqPrice: "48000",
  stopLoss: "",
  takeProfit: "",
  positionIdx: 0,
  openTime: String(BTC_OPENED),
};

const ok = (result: unknown) => ({ retCode: 0, retMsg: "OK", result, time: Date.now() });
const list = (rows: unknown[]) => ok({ list: rows, nextPageCursor: "" });

/** The answer to a Bybit request, or null for a path that is not Bybit's. */
export function bybit(req: IncomingMessage): { status: number; body: unknown } | null {
  const url = new URL(req.url ?? "/", "http://mock");
  if (!url.pathname.startsWith("/v5/")) return null;
  const q = url.searchParams;
  const key = String(req.headers["x-bapi-api-key"] ?? "");
  // Signed requests only, as Bybit would insist.
  if (!key || !req.headers["x-bapi-sign"] || !req.headers["x-bapi-timestamp"]) {
    return { status: 200, body: { retCode: 10003, retMsg: "API key is invalid.", result: {} } };
  }
  switch (url.pathname) {
    case "/v5/user/query-api":
      return {
        status: 200,
        body: ok(
          key === UNSAFE_KEY
            ? { readOnly: 0, uta: 1, ips: ["*"], permissions: { ContractTrade: ["Order", "Position"] } }
            : { readOnly: 1, uta: 1, ips: ["127.0.0.1"], permissions: { ContractTrade: [] } },
        ),
      };
    case "/v5/position/list":
      return { status: 200, body: list(q.get("settleCoin") === "USDT" ? [POSITION] : []) };
    case "/v5/account/transaction-log": {
      const from = Number(q.get("startTime") ?? 0);
      const to = Number(q.get("endTime") ?? Number.MAX_SAFE_INTEGER);
      return { status: 200, body: list(FILLS.filter((f) => Number(f.transactionTime) >= from && Number(f.transactionTime) <= to)) };
    }
    default:
      // Open orders, executions, closed P&L: nothing.
      return { status: 200, body: list([]) };
  }
}
