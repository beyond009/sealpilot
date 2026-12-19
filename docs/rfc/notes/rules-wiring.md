# How the live monitor connects to the rules engines (P4)

The rule checks are plugins: `rules.core` (the default engine) and `rules.custom` (the owner's JavaScript rules).
The live monitor (`crates/sealpilot/src/monitor.rs`) tracks positions and publishes what it sees; the engines
decide what breaks a rule and emit `rule.broken@1`; an app-side sink stores and delivers those alerts. This note
records the pieces and the order of calls in the monitor.

**Status.** Wired (branch `plug-trading`): the monitor emits `live.pass@1` and `account.event@1` and no longer
runs the rules itself. Differences from the design below: the monitor takes the engines' `rule.broken@1` after each
pass and stream event (`rules_sink::take`) and sends them in the old order (the pass's rules, the closes, the
owner's own rules), so stored alerts and deliveries are unchanged; the spawned sink catches the rest, and
`store_and_send` runs one at a time so nothing is sent twice. `trade.closed@1` carries `seen` (the position as the
monitor watched it), which `rules.core` judges. `evaluate` / `on_close` stay in `sealpilot_core` for `rules-core`'s
equivalence test.

## What exists

| Piece | Where | What it does |
|---|---|---|
| Pure engine | `plugins/rules-core/engine` (`sealpilot-rules`) | `check_pass`, `on_close`, `on_stream`, `tag_rules`, `RuleSettings`, `Message` (+ `key()`, `params()`, `from_parts`, `set_account`), `render`, `rule_name`, `severity`. `sealpilot-core` re-exports all of it, so today's paths are unchanged. |
| Data plane | `sealpilot_core::live::{track, advance, Tracked}` | `evaluate` = `track` → `check_pass` → `advance`. `track` updates the trips and stop cover and keeps `last_qty`/`last_upl` from the previous pass; `advance` moves them on. |
| `rules.core` | `plugins/rules-core` | Listens to `live.pass@1`, `trade.closed@1` and `account.event@1`, emits `rule.broken@1` (masked account names, `alert_key`, `ts`, `detail` = Message JSON, `msg_key`, `params`). Its memory (sent keys, last win, daily stop) is in its KV. Provides `rules:core`. |
| `rules.custom` | `plugins/rules-custom` | Runs the enabled JavaScript rules on `live.pass@1` (table `custom_rules`, adopted), emits `rule.broken@1` (`custom`). Provides `rules:custom`. Owns creating, editing and testing the rules (`/api/p/rules.custom/{rules,rules/{id},test,spec}`; the app's `/api/custom-rules` paths forward there). Its trades carry the add counts (`TripRecord.adds`, filled by the app's `TradeStore`). |
| App helpers | `crates/sealpilot/src/plug/rules_sink.rs` | `pass_of`, `live_pass`, `stream_event`, `account_event`, `alert_of`, `store_and_send`, `spawn`. |
| Guard | `GET /api/rules/engines` | `rules::active_engines`; the Live and Rules pages warn when it is empty ("no rules engine") and when only `rules.custom` is on ("the built-in rules are off"). |

The golden harness proves the monitor path (`cargo test -p sealpilot golden`, unchanged except for
`after/alerts.json`, which gained the additive `msg_key`/`params` of the alert list). `rules-core`'s test
`live_pass_path_matches_the_monitor` proves that the plugin path (track → `live.pass` → `check_pass` → advance, and
`trade.closed` → `on_close`) gives the same alerts as `evaluate`/`on_close`.

## The monitor's calls, in order

### 1. `check()`: one pass

Replace

```rust
let (mut alerts, closed) = evaluate(&mut ls, &snap, &rules, &names);
```

with

```rust
let day = day_start(now, rules.tz_offset_min);
let tracked = sealpilot_core::live::track(&mut ls, &snap);
// The rules see this pass's trips with the previous size and result.
crate::plug::rules_sink::live_pass(state, crate::plug::rules_sink::pass_of(&snap, &ls, &tracked, day)).await;
sealpilot_core::live::advance(&mut ls, &snap);
let closed = tracked.closed;
let mut alerts: Vec<Alert> = Vec::new(); // only the trial's equity floor and order updates are left (below)
```

Keep the day roll-over for `day.closed@1`: `ls.day` is no longer moved by `evaluate`, so set it yourself
(`let prev_day = ls.day; ls.day = day;` before `track`), or compare `day` with a stored value.
`known` / `opened` (for `trade.opened@1` and the plan prompts) are unchanged; `tracked.new` is the same set.

### 2. `check()`: closed positions

In the `pending` loop, **stop calling `on_close(...)`** (both arms). Keep `emit::closed(state, &t, ...)`: the
`trade.closed@1` it sends (with `reported`) is what `rules.core` checks for the per-trade loss cap, liquidation and
the last win. Keep the bookkeeping `on_close` did, which the trial reads:

```rust
ls.closed.push(ClosedTrip { account: t.account, inst: t.inst.clone(), dir: t.dir, opened_ms: t.opened_ms,
    closed_ms: t.closed_ms.unwrap_or(t.opened_ms), max_notional: t.max_notional, pnl, liquidated });
ls.closed.retain(|c| closed_ms - c.closed_ms < 8 * DAY);
```

### 3. `check()`: custom rules and rule events

- **Stop calling** `crate::custom_rules::run_live(...)`. `rules.custom` runs them on `live.pass@1`. Nothing else
  is needed for the replay test: it is `rules.custom`'s route now (`/api/p/rules.custom/test`, the old
  `/api/custom-rules/*` paths forward to the plugin), and its "current account" mode uses the last `live.pass@1`
  the plugin heard (until the first one, the monitor's last view). `custom_rules::remember` is gone.
- **Stop calling** `crate::plug::emit::rules(state, &alerts, &names)`: the engines emit `rule.broken@1` themselves.
- `send(state, &rules, alerts)` stays for what is left in `alerts`: the trial's `equity_floor` (a trial check, not a
  rule engine's) and nothing else.

### 4. `on_event()`: streams

Replace the three rule arms (liquidation fill, near liquidation, risk level) with one call:

```rust
crate::plug::rules_sink::account_event(state, account, now, &e).await;
```

Keep the `push_orders` arm (order updates are a notification, not a rule; it moves with the notification plugins, see [notify-wiring.md](notify-wiring.md)) and
`emit::fill`. The stored-key check stays for order updates; for rule alerts the sink does it.

### 5. Start the sink

Once, after `plug::ready(&state)` in `main.rs`: `crate::plug::rules_sink::spawn(state.clone());`

It stores and delivers every `rule.broken@1`: puts the account's real label back (`alert_of`), skips a key already
in `alerts` (stream replays, engine restarts), renders the text in the owner's language (`Locale::lang`, which is
the Rules page's alert language) and calls `monitor::send` (trial count, `alerts` row, channels and push). The
stored `message` is the engine's Message JSON, so `GET /api/alerts` returns `msg_key`/`params` for the Live page.

### 6. After it works

- Delete `sealpilot_core::live::evaluate` and `on_close` (they only wrap the engine) and `plug::emit::rules`.
- Remove the `live_state` fields the rules no longer need from the monitor's state (`sent`, `last_win`,
  `day_stop_hit`; `equity_floor` uses `sent` today, so move that key to the trial first).
- `rules_sink.rs`: drop the `#![allow(dead_code)]`.
- Re-run `cargo test -p sealpilot golden`: the stored alerts and texts must not change. Expected, harmless
  differences: none in `live/*`; `alert_key` order within one pass is the engine's (same as today).

## Behaviour to keep in mind

- With no engine running (`/api/rules/engines` empty), the monitor still tracks positions and sends the trial's
  equity floor and order updates; no rule alert is sent, and the Live and Rules pages say so.
- Turning `rules.core` off and on keeps its memory (KV `state`), so alerts are not repeated after a restart.
- A replacement engine (any plugin with `[provides] services = ["rules:<name>"]` that listens to `live.pass@1`)
  works the same way; `rules-core`'s test `another_engine_can_replace_it` shows the switch.
- `live.pass@1` has no `account` field: filtered `read:trades{accounts=[..]}` grants do not hear it (kernel rule).
