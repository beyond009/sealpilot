# Golden tests of the trading core

Before the trading core moves into plugins (RFC 0001), its current behaviour is frozen as canonical JSON. After
the move the same inputs must give the same snapshots. Only the adapter changes; the fixtures do not.

## What is frozen

Six made-up accounts, one or two per exchange: OKX (hedge mode), Binance portfolio margin (one-way), Binance
USDⓈ-M (hedge mode), Bybit UTA, Gate and Hyperliquid. Each account's data is in that exchange's own API format.
The cases include partial fills, one order split over several fills, adds to a loser, one-way flips (Binance,
Hyperliquid `Long > Short`), positions carried in from before the window (Binance hedge, Gate), funding, fees in BNB
or BTC, an inverse contract (BTC-USD-SWAP), a dated future, liquidations on four venues (OKX type 3, Binance
`INSURANCE_CLEAR`, Bybit `LIQUIDATION`/`BustTrade`, Gate `liq-` text, Hyperliquid `liquidation`), a spot fill that
must be ignored, coins that are off the watch list, coins with no OKX market (kPEPE), and trades on both sides of
the UTC+8 midnight and the month boundary. A Binance CSV export is imported as well, and one file in it is skipped.

The run, on a fixed clock:

| Stage | Code path today | Snapshots |
|---|---|---|
| Adding accounts (key check) and first history sync | `POST /api/accounts` → `api::store_account`, `sync::sync_*`, the exchange clients' paging, `build_trips`, `attach_facts` | `setup/*`, `history/*` |
| History file import | `POST /api/accounts/{id}/import` → `files::parse_binance_file`, `sync::import_parsed` | `import/*` |
| Journal views, rule tags and rule costs | `GET /api/trips`, `/api/dashboard` (tz 0, +480, −300, one account, one month), `/api/trade/fills`, `sealpilot_core::query::group` for every grouping | `views/*` |
| Trial scorecard | `POST /api/trial`, `GET /api/trial` before and after the benchmark | `trial/*` |
| Random-entry benchmark | `bench::pass` three times, candles from the mock's OKX market (fixed price model, fixed seeds from `bench::seed`) | `trial/bench-*` |
| Live monitor | nine scripted polls of `monitor::check` (snapshots read from the exchanges through the mock), raw private-stream messages through each venue's parser and the monitor's event path, a custom rule, rule changes (alert language), the daily report | `live/step-*` |
| After the live day | resyncs started by closed positions, the alert list, ending the trial | `after/*` |

Each live step records the alerts stored (rule, key, message JSON, rendered text), every text delivered to the
notification channel (alerts, note prompts, the report), the saved `live_state`, the stop-timing records,
`GET /api/live` and any API reads the step asks for.

## Layout

```
crates/sealpilot/tests/golden/
  mod.rs        the scenario: loads fixtures, runs the stages in order, compares or records
  adapter.rs    THE ADAPTER: the only file that calls the app (entry points listed below)
  mock.rs       the five exchanges' REST APIs + a notification sink, on 127.0.0.1
  canon.rs      canonical JSON and the readable diff
tests/fixtures/golden/
  input/        generate.py and its output: accounts/*.json, public.json, scenario.json, live.json, files/*.csv
  snapshots/    the recorded outputs, one JSON file per stage
```

Two test-only hooks exist in production files, both behind `#[cfg(test)]`:

- `main.rs`: `now_ms()` returns the harness's clock when one is set on the current thread, and the module is
  declared there (`#[path = "../tests/golden/mod.rs"] mod golden;`), because the core is inside the binary crate.
- `monitor.rs`: `golden_on_event` forwards to the private `on_event` (the stream-event → alert path).

## Running

```
CARGO_INCREMENTAL=0 cargo test -j 3 -p sealpilot golden          # compare (about 70 s; the benchmark and the
                                                                 # first syncs page through the mock with the
                                                                 # clients' real pauses)
GOLDEN_UPDATE=1 cargo test -j 3 -p sealpilot golden              # re-record, then review `git diff`
python3 -I tests/fixtures/golden/input/generate.py               # only to change the scenario itself
```

A mismatch lists, per snapshot file, each differing leaf as `$.path: expected -> actual`.

Canonical form: keys sorted, floats rounded to 12 significant digits (summing the same numbers in another order
still matches; any real change does not), `-0` as `0`. Array order is kept, because it is part of the output (the
trips list is newest first, alerts are in sending order). The clock is fixed for every stage, so no output holds
the real time. The mock answers from the fixtures with each exchange's own filtering and paging (time windows,
cursors, offsets, `after` ids), so the clients run their real loops.

## Replaying after the refactor

1. Keep `tests/fixtures/golden/` unchanged, including `snapshots/`, and keep `mod.rs`, `mock.rs` and `canon.rs`.
2. Change only the bodies of the functions in `adapter.rs`, so that each calls the new entry point:

| Adapter function | Calls today | After the move, call |
|---|---|---|
| `start` | `open_db`, `build_state`, sets every `exchange.*_base` to the mock, `plug::ready` | the app with the exchange plugins pointed at the mock URL (each plugin's base URL setting, or its HTTP egress redirected to the mock) |
| `call`, `get`, `login`, `put_rules`, `add_account`, `create_trial`, `end_trial`, `add_custom_rule` | the web API routes | the same routes; they are the browser's contract and must not change |
| `wait_syncs` | waits for `AppState::syncing` to empty | whatever tells that the history plugins' syncs are done |
| `history` | reads `fills`, `income`, `trips` tables | the history plugin's store, mapped to the same JSON (fills, income, trips with `key`, `source`, `trip`) |
| `trip_keys`, `groups` | `trips` table, `sealpilot_core::query::group`, `streaks` | the journal facade / stats service the AI tools use |
| `import_files` | `POST /api/accounts/{id}/import` | the same route |
| `bench_pass`, `bench_rows` | `bench::pass`, `trade_benchmarks` table | the benchmark plugin's pass and its stored results |
| `monitor_check` | `monitor::check` | one poll of the live-monitor plugin |
| `stream_message` | `stream::okx_events`, `binance_events`, `bybit_events`, `gate_events`, `hl_events`, then `monitor::golden_on_event` | each exchange plugin's stream-message parser, then the monitor plugin's event handler |
| `monitor_state` | `alerts` table, `settings.live_state`, `trip_stop_cover` | the same records from the monitor plugin's storage |
| `add_channel` | a Discord channel row pointing at the mock's `/notify/discord` | a notify channel (or `notify.*` plugin) pointing at the same URL |

3. Run the compare. Any difference is either a regression or a deliberate change; a deliberate one is re-recorded
   with `GOLDEN_UPDATE=1` in its own commit, with the reason in the message.
4. If a plugin talks to the exchanges by WebSocket instead of polling, the live script's `stream` entries already
   hold the raw messages: feed them to the plugin's parser in `stream_message`.
5. Internal storage that disappears (for example `live_state` moving into a plugin's own store) is mapped back to
   the same JSON shape in the adapter. If a field truly no longer exists, drop it from the adapter's output and
   re-record that one stage, saying so in the commit.

## Findings while recording (current behaviour, frozen as is)

- ~~A trade on a coin with no OKX perpetual (Hyperliquid kPEPE) stays "pending" in the benchmark for ever:
  `bench::one` waits for `ExchangeError::Refused` containing `51001`, but `okx_range` builds its message from
  OKX's `msg` text, not the code.~~ Fixed in `sealpilot.bench` (it reads OKX's `code`): the trade is stored
  with no control and the note `no OKX market KPEPE-USDT-SWAP`, and counts under `no_prices`. Re-recorded:
  `trial/bench-2`, `trial/bench-3`, `trial/after-bench`, `after/trial-ended`.
- The daily report lists `equity_floor` by its rule id in "Alerts today" (no display name in `report::rule_name`).

## Gaps

- Live polling goes through `monitor::check`, but the WebSocket connections themselves (login, subscribe,
  reconnect) are not exercised; the messages are handed to the parsers directly.
- Binance's asynchronous history download (`sync::full_history`, a 60-second wait loop) is not run; its file parser
  is, through the import endpoint.
- The AI note in the daily report is empty (no model provider is set up).
