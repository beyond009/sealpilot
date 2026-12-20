# Kraken: the WebSocket change of 1 March 2027

Kraken retires the Derivatives (Futures) WebSocket, `wss://futures.kraken.com/ws/v1`, on **1 March 2027**. The
Unified WebSocket, `wss://uws.kraken.com/v2/private`, replaces it. SealPilot uses this stream only for live updates:
order changes, fills and liquidations arrive within seconds instead of at the next one-minute read.

## What Kraken changes

- **Endpoint.** `wss://futures.kraken.com/ws/v1` stops working on 1 March 2027. Private channels move to
  `wss://uws.kraken.com/v2/private`, and every subscription carries `asset_class: derivatives`.
- **Authentication.** The signed challenge made with a Derivatives (futures.kraken.com) API key is gone. A private
  connection needs a short-lived token from the Spot REST API, `POST https://api.kraken.com/0/private/GetWebSocketsToken`.
  That call is signed with a **kraken.com** API key that has "WebSocket interface" on. Kraken says Derivatives API
  keys do not work with the Unified WebSocket.
- **Messages.** The v1 `event` / `feed` frames (`open_orders`, `fills`, `heartbeat`) become v2 `method` / `channel`
  frames. Orders and fills come from the single `executions` channel (`exec_type`, `order_status`, `liquidated`,
  RFC 3339 times). Clients send `{"method": "ping"}` at least every 60 s.
- The Derivatives **REST** API that SealPilot reads positions, orders, fills and funding from is not affected.

Sources (docs.kraken.com):

- [API change log](https://docs.kraken.com/api/docs/change-log), entry of 12 November 2026: "Derivatives WebSocket
  deprecated … Existing integrations continue to work until 1 March 2027"
- [Derivatives WebSocket guide, "Deprecation and Unified WebSocket"](https://docs.kraken.com/exchange/guides/futures/websockets.md#deprecation-and-unified-websocket)
- [Unified WebSocket](https://docs.kraken.com/exchange/api-reference/unified-websocket.md) and its
  [`executions` channel](https://docs.kraken.com/exchange/api-reference/unified-ws/executions)
- [GetWebSocketsToken](https://docs.kraken.com/api-reference/trading/get-websockets-token) and
  [WebSocket authentication](https://docs.kraken.com/exchange/guides/websockets/authentication.md)

## What SealPilot does

- **With a WebSocket key**, the account streams over the Unified WebSocket. When you add the account, open "WebSocket
  key" and paste a second key created on kraken.com (Settings → API → Create API key). Turn on only "Query Funds",
  "Query Open Orders & Trades", "Query Closed Orders & Trades" and "WebSocket interface". Kraken's Spot API cannot list
  a key's permissions, so SealPilot probes them. The token must be issued. A validate-only order (`validate=true`, never
  sent to the matching engine) and the withdrawal address list must both be refused with
  `EGeneral:Permission denied`. Any other answer refuses the key, exactly as a trading Derivatives key is refused. The
  daily key check repeats these probes. The key is sealed like the Derivatives key, and its secret never leaves the
  vault.
- **Without one**, nothing changes until 1 March 2027. After that date the account opens no stream at all (no retries
  against the retired endpoint). The monitor still reads positions, stops and orders every minute, so alerts arrive up
  to a minute later.
- Existing Kraken accounts get the WebSocket key by being added again (remove, then add with both keys). History is
  downloaded again.
