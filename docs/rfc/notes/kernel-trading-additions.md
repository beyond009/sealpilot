# Kernel additions for trading (P4)

All additions are additive: no existing kernel API, event field or permission changed meaning. Older events
still parse (new fields are optional and omitted when empty).

## Services

| Kind | Trait | Provided by | Notes |
|---|---|---|---|
| `exchange` | `exchange::ExchangeAdapter` | `exchange.okx`, `exchange.binance`, `exchange.bybit`, `exchange.gate`, `exchange.hyperliquid`, `exchange.bitget`, `exchange.deribit`, `exchange.coinbase`, `exchange.kraken` (service name = exchange) | Read-only: check key, view, realized since, close result, equity, private streams, history (incremental, cursor-based), Binance history files. No order API exists. |
| `history.sync` | `exchange::HistorySync` | `sync.history` | `sync_now(account)` (the monitor awaits it before `trade.closed`), `spawn_sync`, `running`, and (default methods, added after 716a1a9) `spawn_full_history`, `jobs`, `import`. |
| `rules` | `rules::RuleEngine` | `rules.core`, `rules.custom` | `rules()` lists what an engine checks; `check(&RuleSet, &LivePass)` is a dry run. Engines emit `rule.broken@1` themselves. `rules::active_engines(&Kernel)` backs the "risk control off" guard. |

Wire types (`kernel::exchange`): `ExchangeAccount`, `KeyCheck`, `ExPosition`, `ExStop`, `ExOrder`,
`AccountView`, `CloseResult`, `OrderUpdate`, `StreamEvent`, `HistFill`, `HistIncome`, `PosSide`, `IncomeKind`,
`HistoryCursor`, `HistoryBatch`, `AdapterError` (inside `anyhow::Error`). JSON shapes match `sealpilot_core`
so values convert through JSON.

## Vault

- `VaultHandle::sign_hmac_sha512` (Gate.io), next to `sign_hmac_sha256` / `sign_ed25519` / `sign_eip712`.
- `VaultHandle::sign_hmac_sha512_b64key` (Kraken Futures: the stored secret is base64, the HMAC key is its decoded
  bytes) and `VaultHandle::sign_es256` / `es256_public_key` (Coinbase CDP keys: ES256 over a JWT's signing input,
  64-byte `r || s`, deterministic per RFC 6979). The EC key is read from PEM (SEC1 `EC PRIVATE KEY` or PKCS#8),
  also when pasted on one line or with literal `\n`. All need `secrets:sign:exchange` and are audited.
- `WsConn::ping(payload)`: a WebSocket ping frame, for servers that drop a quiet client (Kraken Futures).
- `VaultHandle::exchange_key(account)`: the public API key (`exchange/<id>/key`), which exchanges want beside
  each signature. Needs `secrets:sign:exchange`; only the `key` field is readable this way. `secret` and
  `passphrase` never leave the vault: signatures come from the sign calls, and the OKX passphrase is attached
  by egress (`SecretPlacement::Header` for HTTPS, `WsConn::send_with_secret` for the WebSocket login frame).
- The app's secret backend serves `exchange/<id>/{key,secret,passphrase}` from the sealed `accounts` rows, as
  before.
- OAuth refresh-token grants (tastytrade): `SecretPlacement::OAuth2Bearer(OAuth2Grant)` makes egress mint and
  cache the access token and attach it; `VaultHandle::oauth2_scopes` / `oauth2_probe` let a key check learn what a
  grant may do (scope names and OAuth error codes only, never a token). The exchange crate's `HttpRequest::attach`
  (`Attach::Header { name, field }` or `Attach::OAuth2`) says which stored field goes where; the plugin's transport
  turns it into the `SecretPlacement`. All need `secrets:sign:exchange` and are audited (labels only).

## WebSocket egress: `ctx.ws()`

`WsClient::connect(url)` → `WsConn` (`send_text`, `send_with_secret`, `pong`, `recv`).

- `wss://` only; no credentials in the URL; host must be a manifest `net:<host>`; IP literals are refused.
- The kernel resolves the host, refuses any non-public address, and the transport connects only to the
  checked addresses (no proxy). Same code path as HTTPS egress (`EgressClient::check_scheme`).
- `send_with_secret(template, ref)`: the template must contain `SECRET_PLACEHOLDER` exactly once; it is
  replaced with the JSON-escaped secret after the secret's permission check. Frames are never printed
  (`Debug` shows only lengths), errors carry only the error kind.
- Frame size capped at `Limits::egress_max_response`; connect timeout `Limits::egress_timeout`.
- Audit: `net:<host>` on connect (allowed and denied), the secret's permission on `send_with_secret`.
- Last hop: `KernelConfig::ws: Arc<dyn WsTransport>` (production `TungsteniteWs`; tests `testing::FakeWs`,
  which records connections and frames and answers per host from a script).

## `write:trades` and `TradeWriter`

- New write object `trades` (risk High). `Manifest::check_trust` refuses any manifest that asks for it unless
  the plugin is official **and** its id is in `TRADE_WRITERS` (= `["sync.history", "import.csv"]`). `sync.`
  (and `trial.`, `bench.`, `import.`, `export.`) are reserved id prefixes.
- `KernelConfig::trade_writer: Option<Arc<dyn TradeWriter>>`, implemented by the app over `fills`, `income`,
  `trips`, `history_jobs` and the account's sync columns. Methods: `cursor`, `insert_fills` (returns the new
  ones, so `fill@1` is emitted for new fills only, with real fees), `insert_income`, `fills`, `income`,
  `trips` / `save_trips(replace)` (trips as the app's trip JSON, `sealpilot_core::Trip`, so fill facts
  survive), `set_income_cursor`, `set_sync_status`, and the Binance file jobs `jobs` / `find_job` /
  `add_job` / `set_job`. No SQL. (`history_jobs` stays in place behind this facade rather than as an adopted
  table: adopted tables are read-only to plugins.)
- File imports (`import.csv`): `add_manual_account(exchange, label)` makes an account of kind `MANUAL_KIND`
  (`"manual"`: no key, never key-checked or synced); `insert_import(account, import, fills, income)` stores rows
  tagged with the import's id (columns `fills.import_id` / `income.import_id`, migration 0018) and returns what
  was new; `delete_import(account, import)` deletes exactly those rows (undo). The app implements all three; the
  trait's defaults answer `Unavailable`.
- Plugins call `ctx.trade_writer()` (`TradeWrites`): every call checks `write:trades` and is audited.
- `TradeStore::income(q)` (read, `read:trades`): funding, liquidation fees and other income rows as
  `IncomeRecord`, narrowed and capped like `fills`; used by `export.reports` so a fills export carries funding and
  imports back to the same figures.
- `testing::test_kernel().trade_writer(..)` and `.egress(..)` (a custom `EgressTransport`, e.g. a recorded
  exchange, behind the real checks).

## Events

New (both need `read:trades`, listed in `TRADE_EVENTS`; not durable):

- `live.pass@1` (`LivePass`): one monitor pass over every account: `ts`, `day`, the exchanges' positions /
  stops / orders, `day_pnl` per account, `failed` accounts, tracked `trips` after the pass (`LiveTrip`, the
  JSON shape of `sealpilot_core::live::LiveTrip`), `opened` keys and `closed` trips. It has no `account`
  field, so filtered `read:trades{accounts=[..]}` grants do not hear it.
- `account.event@1` (`AccountEvent { account, ts, event: StreamEvent }`): order updates, near-liquidation
  warnings, risk levels, from private streams.

Additive fields:

- `trade.opened@1`: `first_seen_ms`.
- `trade.closed@1`: `history_key` (the synced trip's key; the trip then carries real fee/funding split),
  `reported` (the exchange's close result as the monitor got it) and `seen` (`SeenClose`: the position as the
  monitor watched it, first and last sighting, largest notional, last mark). The monitor syncs the account
  before it emits, so the event comes after the sync (up to the sync's time later than before). Rules about the
  close judge `seen` (what the owner saw); `trip` is what the exchange booked.
- `rule.broken@1`: `alert_key` (engine's de-duplication key, also the alert store key), `ts`, `detail` (the
  engine's structured message, labels masked).
- `trade.closed@1` and `rule.broken@1`: `test` (omitted when false), for the owner's pipeline self-test.

## Test events

`Event::is_test` (default false; `TradeClosed` and `RuleBroken` return their `test` field; a JSON payload counts
when it has `"test": true`). The kernel never logs a test event, whatever `DURABLE` says, and hands it only to
listeners of plugins matching `TEST_HEARS` (`["rules."]`, a reserved prefix) — `hears_tests(id)`. The tap still
carries it, with `TappedEvent::test` set (not serialized), so the app's self-test can read the engines' answers;
the app's rule sink, the monitor's collector and the browser event stream drop tapped test events. An engine
that hears a test trade must not remember it (`rules.core` judges it on a copy of its state and marks its answers
`test`).

## Clock

`KernelConfig::clock` (default `system_now_ms`) and `Ctx::now_ms()` / `Kernel::now_ms()`: plugins read the app's
clock, so the golden tests' fixed clock reaches them.

## Adapter: candles

`ExchangeAdapter::candles(venue, inst, base, from, to, now)` (default: unsupported): public candles for the
trade chart. Binance answers for its own instruments; OKX answers for any venue from its perpetuals. The app's
`/api/candles` asks Binance first for Binance trades, then OKX, as before.

## UI slot `accounts.exchange`

Added to UI slots v1 (kernel, `sp-plugin`, `@sealpilot/plugin-client`, RFC §8). The `exchange.*` plugins bring the
accounts page's key fields (key `fields`), the hint under them (`hint`) and a card's extra buttons (`actions`:
Binance's history download and file import). Shared code: `plugins/exchange-common/client/kit.tsx`.

## `RuleSet@1`

`rules::RuleSet`: limits (`max_loss_usd`, `max_open_risk_mult`, `max_hold_hours`, `cooldown_after_win_min`,
`daily_loss_limit_usd`, `max_same_direction`, `no_stop_grace_min`, `remind_min`), `watchlist`, `enabled`
(rule id → bool; missing = on), `tz_offset_min`, `alert_lang`, and `extra` (every other field of the rules
document, written back unchanged). Read with `RuleSet::from_json(ctx.journal().rules()?)`.

## Tests

`crates/kernel/tests/trading.rs`: WebSocket scheme/host/IP checks and audit; passphrase placement in a login
frame with no secret in audit; signing and key reads denied without `secrets:sign:exchange`; `write:trades`
trust rule; trade writes need the grant and are audited; `live.pass` / `account.event` need `read:trades`;
old `rule.broken` payloads still parse.
