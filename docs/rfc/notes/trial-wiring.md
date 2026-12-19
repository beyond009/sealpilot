# Wiring sealpilot.trial and sealpilot.bench into the monitor

> **Done** (branch `plug-trading`): steps 1–5 and 7 below. The monitor no longer records stop timing or checks
> the equity floor; it sends the plugins' `equity_floor` `rule.broken@1` after the pass's other alerts, as before;
> `monitor::send` runs `alert.render@1` (context `{key, ts, rule, account}`) for every alert; the daily report
> appends every `report-section` in order; `api.rs` emits `account.event@1` `AccountChanged` when an account is
> added or removed; `trial.rs` and `bench.rs` are gone, and so is `AppState.exchange`. Golden passes unchanged.

Status: the plugins are built in, on by default, and serve the Trial page, `/api/trial*` (an alias of
`/api/p/sealpilot.trial/trial*`) and the benchmark. Some of the trial's work is still done by `monitor.rs`
through `crates/sealpilot/src/trial.rs`. This note lists what the monitor must stop doing, and in which order,
so the work is done once. It belongs to whoever owns `monitor.rs` and the notify wiring (the trading agent).
The trial agent did not touch `monitor.rs`.

## What each plugin does

| Plugin | Listens | Emits / provides | Tables (adopted) |
|---|---|---|---|
| `sealpilot.trial` | `live.pass@1`, `rule.broken@1`, `trade.closed@1`, `account.event@1` | `rule.broken@1` (`equity_floor`), waterfall `alert.render@1`, service `report-section:trial` | `trial_periods`, `trip_stop_cover`, own `p_sealpilot_trial__broken` |
| `sealpilot.bench` | `trade.closed@1` | service `bench:default` (`TradeBench`), rpc `trade`/`request`/`status`/`pass`, slots `trade.panel`, `trial.section` | `trade_benchmarks`, `candle_cache`, own `p_sealpilot_bench__queue` |

Permissions: trial reads `trades`, `rules`, `alerts` and `accounts` and optionally injects `bench`, `exchange`
and `locale`. Bench reads `trades` and has net access to `www.okx.com` only.

## What the monitor must stop doing

Do each step in one commit, together with the event that replaces it. Otherwise the work is done twice, or
not at all.

1. **Stop timing** (`monitor.rs:251`, `crate::trial::record_cover(state, &closed)`).
   Emit `live.pass@1` on every pass, with `closed` holding the positions closed this pass (`LiveTrip` with
   `first_full_ms` and `first_stop` set). The plugin writes `trip_stop_cover` with `INSERT OR IGNORE`, so a
   pass where both run does no harm. Then delete the call. `main.rs`'s `observed-stops` test calls
   `trial::record_cover` to seed a row: insert it with SQL instead.
2. **Equity floor** (`monitor.rs:341`, `equity_floor`, with its `static LAST`).
   With `live.pass@1` (and `account.event@1` `AccountChanged`, so a new key is checked at once), the plugin
   asks `ExchangeAdapter::equity` for each period account at most once a minute (like the old `static LAST`). When equity is at or below
   the floor, it emits `rule.broken@1` with `rule_id = "equity_floor"`, severity `breach`,
   `alert_key = "equity_floor|<account>"`, `ts`, and `detail` = `Message::EquityFloor` as JSON
   (`{"type":"equity_floor",...}`). It sends again after `remind_min`, and not at all once equity is back above
   the floor. **The notify sink must store and deliver plugin-emitted `rule.broken`** (render `detail` with
   `live::render`). Until then the alert is not sent. Once the sink delivers it, delete `equity_floor`: if
   both run, the owner gets two alerts.
3. **Broken-rule numbering** (`monitor.rs:396`, `nth_violation` and `with_count`).
   Before an alert is stored or sent, run `kernel.run_waterfall(AlertRender { text, lang, context })` with
   `context = {"key": alert_key, "ts": alert ts, "rule": rule id, "account": id}`. The plugin appends "(broken
   rule #N this period)" / "（本期第 N 次违规）" to the first line. It numbers keys by their first `ts` in its
   own table, which it fills from `rule.broken@1` and, on start, from stored alerts since the period began.
   The order of the listener and the waterfall does not matter. Reminders (same key, later ts) get no
   number. Delete the two calls in the same commit.
4. **Daily report** (`monitor.rs:511`, `crate::trial::report_line`).
   Collect `kernel.services_of::<dyn ReportSection>()`, sort by `order()` (trial is 20), and append each
   `section(now_ms, lang)` that returns `Some`, separated by blank lines. Do the same for the journal's line
   when it becomes a section.
5. **Account changes**: emit `account.event@1` (`AccountChanged`) when an account is added, edited or removed.
   Only the equity floor uses it.
6. **Rule settings**: `api.rs` keeps writing `settings.rule_thresholds_changed_at` when thresholds change.
   The plugin reads it through `legacy_setting` (row added to `kernel/src/legacy.rs`). If the rules agent
   moves rules into `rules.core`, it must keep writing that row, or emit an event and tell the trial plugin.
7. When 1–4 are done, delete `crates/sealpilot/src/trial.rs` and `crates/sealpilot/src/bench.rs` (only
   `load()` is left there, which `trial::card` uses), and the `mod` lines in `main.rs`.

The benchmark needs nothing from the monitor. It runs on `trade.closed@1`, which the monitor already emits,
and every `every_min` (5). The old `tokio::spawn(bench::run(..))` is gone.

## Kernel and app additions (all additive)

- `kernel/src/review.rs`: `ReportSection` (kind `report-section`) and `TradeBench` (kind `bench`) with
  `BenchResult`.
- Slot `trial.section` (manifest `UI_SLOTS`, permissions, `SLOTS_V1` in plugin-client): sections under
  the scorecard. Props are `{trial, card, trips}`. Bench fills it with the random-entries comparison.
- `KernelConfig::clock` and `Ctx::now_ms()`: the app passes `crate::now_ms`, so the golden harness's fixed
  clock reaches plugins. Also `TestKernelBuilder::clock`.
- Legacy setting row `("sealpilot.trial", "rule_thresholds_changed_at")`.
- `AppTrades::trips_json` returns the stored trip JSON (with `facts`), oldest open first. The default dropped
  `facts`, which the scorecard needs for the taker share.
- Web: `@sealpilot/plugin-client/host` is shared with plugin bundles (for `Slot`). The Trial page shows only
  while a `nav.page` with key `trial` is registered, so turning the plugin off hides it.
- Golden: `adapter.rs` calls `sealpilot.bench`'s `rpc/pass` and points `www.okx.com` egress at the mock. The
  kPEPE snapshot was re-recorded in its own commit (see golden-trading.md).
