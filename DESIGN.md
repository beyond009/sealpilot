# SealPilot design

SealPilot is a self-hosted trading co-pilot. You run it on your own server, connect your exchange accounts with
**read-only** API keys, and it gives you:

1. **A dashboard built from your full history**: equity curve, monthly results, biggest losses, holding time,
   fees and funding, per-instrument results, and how much your own rules would have saved you.
2. **Live monitoring with alerts**: rule checks on every position and stop (no stop, adding to a loser,
   too many positions in one direction, daily loss limit, …), pushed to Telegram, Discord, email, Resend, browser
   push or WeChat relays.
3. **A daily report**, a per-trade journal (notes, tags, plans) and trial periods.
4. **Optional AI features** that read your trades through a privacy filter, with a model provider you choose.

It never places, changes or cancels orders, and it refuses keys that can trade or withdraw.

This file describes the system as it is. The plugin architecture is specified in
[RFC 0001](docs/rfc/0001-plugins.md); implementation records are in [docs/rfc/notes/](docs/rfc/notes/).

## Principles

- **Your keys stay on your server.** No telemetry, no phone-home. Nobody else sees keys. Trades and alerts reach
  only the services you configure: notification services receive the alert text, and model providers (only if you
  turn on an AI feature) receive trade data with account labels replaced, never a key. The plugin marketplace index
  is fetched only when you open the Market tab or check for updates.
- **One binary, one database.** A single Rust executable serves the API and the web UI; all state is one SQLite
  file in `data/`. `docker compose up` is the whole install. Backups are encrypted to the owner's age key and kept
  locally, on GitHub or pulled over ssh ([Backups](#backups)); the master key (kept outside `data/`, see
  [Key storage](#key-storage)) is backed up by the owner, separately.
- **Read-only by construction.** A key is checked for read-only permissions when it is added, and refused if it can
  trade, transfer or withdraw; it is checked again on every start and once a day ([Key re-check](#key-re-check)). The exchange clients implement read endpoints only (plus Binance's listen key, which
  grants no trading), and the kernel has no order API and no permission that could grant one.
- **Rules you choose.** Every rule can be switched off and every threshold changed; nothing is on by surprise.
- **A small core, everything else a plugin.** Features are plugins that can be turned on and off without a restart,
  under one permission model.

## Architecture

```
            ┌──────────────────────── sealpilot (one process) ─────────────────────────┐
 browser ──►│ axum HTTP: /api/*, /api/p/<plugin>/*, /hook/<plugin>/*, embedded web UI    │
            │                                                                           │
            │ app core                                                                  │
            │   accounts ─► exchange clients (REST + private streams, read-only)        │
            │   history sync (hourly) ─► fills, income, trips                           │
            │   live monitor (every 60 s + on each stream event) ─► rules ─► alerts     │
            │   daily report, trial periods, random-entry benchmark                     │
            │                                                                           │
            │ kernel: identity · vault · storage · trade data · events · permissions    │
            │         · audit · LLM gateway (privacy filter) · egress checks            │
            │   ├─ built-in plugins (Rust, linked in): rules.*, journal.*, llm.*, ai.*, │
            │   │                                       mcp.server, health.*, notify.*  │
            │   ├─ WASM host (wasmtime, no WASI): third-party .spx plugins             │
            │   └─ process bridge (JSON-RPC, developer mode only)                      │
            │                                                                           │
            │ SQLite (sqlx, WAL)                                                        │
            └───────────────────────────────────────────────────────────────────────────┘
```

### Core and plugins

The **core** is the app plus the kernel.

- The **kernel** (`crates/kernel`) owns what every plugin shares: identity, sealed secrets (the vault), storage
  namespaces and migrations, the trade data plane, events, services, permissions, audit, outbound network checks and
  the LLM gateway. A plugin receives a `Ctx`; everything it registers (routes, hooks, timers, listeners, services,
  UI slots) is an effect undone when the plugin stops, so enabling and disabling need no restart.
- The **app** (`crates/sealpilot`) builds the kernel and still holds the parts that have not moved into plugins
  yet: accounts and the exchange clients, history sync, the live monitor, the daily report, trial periods and the
  benchmark, auth and the HTTP shell.

**Plugins** come in three kinds with one permission model (RFC 0001 §5):

| kind | runs as | who ships it |
| --- | --- | --- |
| built-in | Rust crates in `plugins/`, registered at link time | this repository (official, reserved id prefixes) |
| WASM | components on wasmtime: no WASI, 2 s per call, 64 MiB memory, permission-checked imports | anyone; signed `.spx` packages |
| process | a local program over JSON-RPC | the owner, in developer mode only |

Built-in plugins today:

| group | plugins | state |
| --- | --- | --- |
| Rules | `rules.core` (default engine), `rules.custom` (JavaScript rules in QuickJS) | engines, settings and Rules pages are plugins; the live monitor still runs the same engine code in-process ([rules-wiring](docs/rfc/notes/rules-wiring.md)) |
| Journal | `journal.notes` (notes, tags), `journal.plans` (plans and their stops) | plugins |
| Model providers | `llm.openai-compat`, `llm.anthropic`, `llm.gemini` | plugins |
| AI features | `ai.chat`, `ai.review`, `ai.coach`, `ai.daily`, `ai.weekly`, `ai.alert-advice`, `ai.precedent`, `ai.mind` | plugins |
| MCP | `mcp.server` | plugin |
| Health | `health.ios-shortcut` | plugin |
| Notifications | `notify.telegram`, `.discord`, `.email`, `.resend`, `.wecom`, `.serverchan`, `.pushplus`, `.webpush` | built and tested, not yet linked into the app: alerts are still delivered by the app's channel code ([notify-wiring](docs/rfc/notes/notify-wiring.md)) |

Browser parts of plugins register into UI slots through `@sealpilot/plugin-client`. Official plugins run in the
page; third-party UI runs in an opaque-origin `<iframe sandbox="allow-scripts">` behind a permission-checked bridge.

### Crates

| Crate | Role |
| --- | --- |
| `sealpilot-core` | Domain types, round trips, live tracking, history statistics, trial and benchmark scoring, report text. Pure, no I/O. Re-exports the rule engine. |
| `sealpilot-rules` (`plugins/rules-core/engine`) | The rule checks, rule costs, rule settings and alert texts. Pure. |
| `sealpilot-exchange` | Read-only clients for OKX, Binance (Portfolio Margin and USDⓈ-M), Bybit, Gate, Bitget, Deribit, Hyperliquid, Coinbase Advanced Trade and Kraken Futures: REST, private streams, history files. Requests are signed through a `Keys` trait (HMACs, ES256), so a client never holds the secret. |
| `sealpilot-notify` | Message formatting and the channel clients the app uses today. |
| `sealpilot-ai`, `sealpilot-ai-kit` | Model wire protocols (OpenAI-compatible, Anthropic, Gemini) and shared parts of the `ai.*` and `llm.*` plugins. |
| `sealpilot-kernel` | The plugin kernel (above). |
| `sealpilot-wasm-host` | wasmtime host for the WIT package `sealpilot:plugin@0.1.0` (`wit/`). |
| `sealpilot-plugin` (`crates/plugin-guest`) | Guest SDK for WASM plugin authors. |
| `sp-plugin` | CLI: scaffold, build, lint, inspect, test, pack, sign, verify, marketplace index and revocation. |
| `sealpilot` (bin) | Config, SQLite, key sealing, auth, HTTP API, exchange sync, live monitor, scheduler, encrypted backups, plugin installer, embedded web UI. |

`web/` holds the React + Vite UI, built into `web/dist` and embedded in the binary, plus the packages
`@sealpilot/plugin-client` and `@sealpilot/ui`.

### Data (SQLite)

App tables (`crates/sealpilot/migrations`; 0001–0016 are frozen as the kernel's baseline, later ones are additive):

- `settings` – key/value: rule settings, timezone, report time, the live monitor's state (`live_state`), the VAPID
  key, plugin installer settings, backup settings and status (`backup`, `backup_status`), the sealed GitHub token
  for backups (`backup_github_token`), the watchdog's record (`watchdog_alerted`) and the self-test's schedule
  (`selftest`).
- `users` – one admin account (argon2 password hash); sessions in `sessions`.
- `accounts` – exchange, label, account kind, sealed key material, IP restriction seen at the check, sync status,
  and (0017) the last key re-check: `key_state`, `key_checked_at`, `key_problems`, `key_error`/`key_error_at`,
  `key_alerted`.
- `fills` – every fill from history sync; unique per (account, exchange trade id).
- `income` – funding, fees, liquidation fees, transfers.
- `trips` – round trips rebuilt from fills (open → flat), with result, fees, funding, hold time, rule tags.
- `history_jobs` – Binance's asynchronous history downloads.
- `alerts` – every alert sent: rule, de-duplication key, the structured message and the text that was sent.
- `channels`, `push_subscriptions` – notification channels and browser push subscriptions (secrets sealed).
- `custom_rules`, `trial_periods`, `trade_benchmarks`, `candle_cache`, `trip_stop_cover`, `trip_notes`,
  `position_plans` – custom rules, trials, the benchmark, and journal data.
- `ai_usage`, `ai_notes`, `ai_precedents`, `mind_checkins`, `health_days` – AI features and health data.

Kernel tables (`crates/kernel/migrations`): `kernel_event_log` and `kernel_event_cursor` (durable events),
`kernel_audit`, `kernel_plugin_state`, `kernel_plugin_migrations`, `kernel_kv`, `kernel_hook_token` and
`kernel_table_owner` (which plugin adopted which app table or rows). A plugin's own tables are named
`p_<id>_*`; a SQLite authorizer keeps it inside that namespace.

### Key storage

API secrets, passphrases, channel tokens, push subscriptions, the VAPID key and model provider keys are sealed with
AES-256-GCM, each bound to its row by associated data. The key comes from `SEALPILOT_MASTER_KEY` (base64 or hex of
32 bytes) or, when that is unset, from `SEALPILOT_MASTER_KEY_FILE` (default `secrets/master.key`, outside `data/`),
which is created with mode 600 on first start; a key file readable by other users is refused. A stolen database
file alone does not reveal keys. Plugins never receive a secret: the kernel signs exchange requests and places
tokens into outgoing requests itself. The account form records whether the exchange reports the key as IP-restricted;
users are told to bind each key to the server's IP.

### Key re-check

A key accepted as read-only can be widened on the exchange later, or revoked. `crates/sealpilot/src/keycheck.rs`
runs the adapter's `check_key` (the same check as when the account was added) on every account:

- **When:** once the kernel has settled after start (plus a minute, so the monitor's first pass goes first), then
  every 24 h ± 1 h of jitter; and on demand from the account card's "Re-check key" button
  (`POST /api/accounts/{id}/key-check`).
- **Rate limits:** one check at a time across all accounts, at least 3 s apart (the manual check waits its turn).
- **`unsafe`:** the exchange says the key is no longer read-only (it can trade, transfer or withdraw). SealPilot keeps
  only reading with it, which is all its clients can do, and alerts the owner on every notification channel in the
  alert language: "Key gained trading permission: create a new read-only key" / "API Key 获得了交易权限：请新建只读
  Key". The Accounts and Live pages show a red banner for the account until a new check finds it read-only.
- **`invalid`:** the exchange rejects the key (revoked, deleted, bad signature). Alerted once; shown on the card.
- **No answer** (network, HTTP 429/418/5xx, the exchanges' rate-limit and clock-skew codes, a blocked location, a
  timeout) is not a failure: the state stays as it was, the error kind is shown on the card, and the periodic run
  retries those accounts after 30 s, 2 min, 10 min and 30 min, then waits for the next run. No alert.
- **Alerts:** only on a change to `unsafe` or `invalid` (`key_alerted` remembers what was sent, so a restart or an
  unchanged state never alerts twice); back to `ok` clears it, so a later change alerts again.
- **API:** `GET /api/accounts` adds `key_check { state, checked_at, problems, issues, error, error_at }` once a
  re-check has run (absent before, so the golden snapshots are unchanged). No key material is stored, logged or
  returned: errors are kept as their kind.
- **Problem codes:** each problem is a stable code (`crates/exchange/src/keyproblem.rs`: `can_trade`,
  `extra_permissions`, `missing_scope`, …), the venue whose advice applies, and a detail in the exchange's own words
  (flag names, scopes, a refusal). `issues` carries them, each with its English text; `problems` keeps the English
  texts for older clients. The web app translates the codes with the venue's advice (`web/src/i18n-keycheck.ts`,
  kept in step by a Rust test) and shows the text for a code it does not know; alerts use the alert language.
  A refused new key answers the same `issues` next to the English `details`. `key_problems` holds the issues as
  JSON objects; rows stored before codes hold plain strings, which are read and shown as they are.

### Backups

`crates/sealpilot/src/backup/` makes encrypted offsite backups that can be restored without trusting the server
(operator steps in [docs/deploy.md](docs/deploy.md#encrypted-backups)).

- **What:** an online snapshot (`VACUUM INTO`) of the database, with `manifest.json` (format, app version, app and
  kernel schema, time, sha256 and size of the database, rows per table, `master_key_included: false`), in a tar,
  compressed with zstd, encrypted with age to one or more public keys: X25519 (`age1…`) or post-quantum
  (`age1pq1…`), one kind per list. Secrets inside the database stay sealed by the master key; the master key is
  never in a backup. A sidecar `<file>.json` holds the encrypted file's size and sha256 and nothing secret.
- **When:** `sealpilot backup` (CLI), the card's "Back up now" (`POST /api/backup/run`), and a daily run at the
  owner's hour in the rules' time zone, off by default (`PUT /api/backup` turns it on; a run missed while the
  server was down runs when it is back). One run at a time.
- **Where:** always the local folder (`SEALPILOT_BACKUP_DIR`, default `<data dir>/backups`; folder 700, files 600);
  optionally the assets of one release in a private GitHub repository (`api.github.com` and `uploads.github.com`
  only, through a `Transport` trait that tests replace); and pull mode, `scripts/pull-backup.sh` on the owner's
  machine over ssh. Retention, local and GitHub alike: the newest backup of each of the last 7 days, 4 ISO weeks
  and 6 months (UTC) that have one, plus the newest.
- **Secrets:** the server holds public keys only; a pasted private key is refused without being echoed. The GitHub
  token (fine-grained, one repository, Contents read/write) is sealed in `settings` (`backup:github` context), is
  write-only in the API, goes only into the Authorization header, and is scrubbed from every error. Runs are audited
  as `app.backup` / `backup:<daily|manual|cli|github>` with no payload.
- **Failures** are recorded in `backup_status`, shown on the card, and alerted once through the alert sink in the
  alert language ("SealPilot backup failed: …" / "SealPilot 备份失败：…"); the next success re-arms the alert.
- **Restore:** `sealpilot restore --from <file> --identity <age key file> [--verify-only] [--force]` checks the
  sidecar, age's authentication, the database's sha256, `PRAGMA integrity_check` and every table's row count, in a
  temporary folder, before touching the data folder. It refuses to replace a database without `--force` (the old
  one is kept as `sealpilot.db.pre-restore-<time>`), refuses a schema newer than the binary, and runs the app and
  kernel migrations afterwards. It needs no master key and runs before the server's config loads.

### Monitoring health

Three checks, from the inside out, so the owner learns when the monitoring itself is broken
(`crates/sealpilot/src/ops/`).

- **Pipeline self-test** (opt-in). The Channels page's "Send a test alert" button (`POST /api/ops/selftest`), and
  an optional weekly run (off by default; `PUT /api/ops/selftest {"weekly": true}`, the first run a week after it
  is turned on). It sends one synthetic closed trade (`TEST-USDT-SWAP`, account 0, a loss of 1.5 × the per-trade
  limit) through the real path, timing each stage:
  1. `trade.closed@1` with `test: true` on the kernel bus;
  2. the rules engines' answers, `rule.broken@1` marked `test`, read from the kernel tap (`rules.core` judges the
     trade on a copy of its memory and drops it; with the close rules off it still answers `self_test`);
  3. the alert sink's rendering in the alert language, every line prefixed `[TEST]` / `[测试]`;
  4. delivery to every enabled channel through the `notify.*` plugins, with each channel's answer;
  5. the daily report's lines for the trade, as a preview (never sent).

  The result panel ticks or crosses each stage, shows the time taken and which channels accepted. **Test events
  are a kernel rule**: an event whose payload says `"test": true` (`Event::is_test`) is never written to
  `kernel_event_log`, and reaches only listeners of plugins in `TEST_HEARS` (`rules.`, a reserved prefix: the
  official engines). `sync.history`, the trial, the benchmark, AI features and third-party plugins never hear it;
  the app's rule sink, the monitor and the browser event stream skip tapped test events. Nothing is stored: no
  trade, fill, stat, alert row, scorecard, trial or benchmark change (the tests compare every table before and
  after). Only the channels' own delivery status moves, because a message really went out.
- **Watchdog.** The monitor records each completed pass and which accounts it read; the stream tasks record
  whether each private stream is connected (open for 20 s, or an event, counts as up; down from the first drop).
  Every 30 s, apart from the monitor's loop, the watchdog checks: no account read for **5 minutes** while accounts
  exist is a stall; a stream down for more than **10 minutes** is an outage. Each change is sent once through the
  alert sink in the alert language ("SealPilot monitoring stalled …" / "SealPilot 监控已停滞 …", "the exchange
  stream (WebSocket) has been down …" / "交易所实时推送（WebSocket）已断开 …"), and the recovery once.
  `settings.watchdog_alerted` keeps what was told, so an unchanged state or a restart never repeats it. The
  sidebar footer shows a pill: "Monitoring ok" / "Monitoring stalled" / "stream down" (`GET /api/ops/status`).
- **External heartbeat.** `GET /api/health` is public and returns only
  `{"ok": bool, "monitor_age_s": n, "version": "…"}` (no account data, no counts); `ok` is false while stalled.
  `.github/workflows/heartbeat.yml` fetches the URL in the repository variable `HEARTBEAT_URL` every 15 minutes
  and fails (GitHub then emails the owner) when it is unreachable, not ok, or `monitor_age_s` > 600; it skips
  when the variable is unset ([deploy.md](docs/deploy.md#external-heartbeat-github-actions)). iPhone Health's
  session view, which used `GET /api/health` before, is at `GET /api/health/days`. `GET /health` (no `/api`)
  stays the container's liveness check.

### Rules

| Rule | Live | History |
| --- | --- | --- |
| No stop within N minutes of opening / stop covers part of the position | ✓ | — |
| Loss at the stop above the per-trade limit | ✓ | — |
| Total risk of all stops above K × per-trade limit | ✓ | — |
| Added to a losing position | ✓ | ✓ |
| Held longer than H hours | ✓ | ✓ |
| More than M positions in one direction | ✓ | ✓ |
| New trade within C minutes of a winning close | ✓ | ✓ |
| New trade after the daily loss limit | ✓ | ✓ |
| Loss of a closed trade above the limit | ✓ | ✓ |
| Liquidation / liquidation warning | ✓ | ✓ |
| Instrument outside the user's list | ✓ | ✓ |

The same engine (`sealpilot-rules`) runs on history ("what breaking each rule cost you") and live. Custom rules in
JavaScript run in a QuickJS sandbox and can only read and alert ([docs/custom-rules.md](docs/custom-rules.md)). A
trial period adds its own equity-floor alert.

### Exchanges

- OKX: swaps and futures (positions-history for full trade results, fills, bills archives for older years).
- Binance Portfolio Margin: UM fills via the asynchronous download (years of history), income, conditional/algo
  orders, user stream.
- Binance USDⓈ-M futures (fapi): the same for non-PM accounts.
- Bybit unified accounts, Gate USDT futures.
- Bitget USDT-M perpetuals, classic accounts (`/api/v2/mix`, kind `bitget`) and unified trading accounts (`/api/v3`,
  kind `bitget_uta`); the key check finds which one a key belongs to (`/api/v3/account/settings`). Classic keys must
  hold only the read-only authorities of `/api/v2/spot/account/info` (`cpor`, `coor`, ...); unified keys must report
  `permType: read-only` and no withdrawal. The passphrase is placed by the kernel, as OKX's. Classic history merges
  Bitget's closed positions (fees and funding included, liquidations marked from `burst_*` fills); unified history is
  rebuilt from fills and financial records. Sizes are in the base coin. 90 days of history.
- Deribit: BTC/ETH perpetuals and dated futures, coin-margined (sizes in USD, results and fees in the coin, converted
  at the trade's index price) and USDC-settled (`BTC_USDC-PERPETUAL`, already in coins and USDC). Each REST request
  is signed with `deri-hmac-sha256` through the vault; no access token is kept. The key check asks `public/auth`
  (`client_signature`) for every write scope with a 60 s expiry: Deribit narrows the grant to the key's own scopes,
  so a `read_write` scope in the answer means the key can write, and it is refused; `account:read` and `trade:read`
  are required. History is fill-based: trades (`kind=future`), deliveries and perpetual funding (`interest_pl`) from
  the transaction log, a year back on first sync. The stream logs in with `account:read trade:read` only.
- Options (Deribit) are a known gap: the trade model (`Fill`, `Trip`, `Position`) has no instrument kind, strike,
  expiry or premium. Options positions are shown in Live (USD at the index, no leverage or liquidation price; the
  stop rules can flag them), and their trades are kept out of fills and trips; they still count in the day's
  realized result (`realized_since`), which the daily loss limit reads.
- Hyperliquid: a wallet address only, no key.
- Coinbase Advanced Trade (`exchange.coinbase`): US futures through the FCM (`/cfm/positions`; fixed-expiry and
  perpetual-style `-CDE` contracts, sized by the product's `contract_size`), open orders, and fills of futures and
  USD-quoted spot. A CDP key: its name and an EC (P-256) private key; every request carries a 2-minute JWT signed
  ES256 by the kernel vault (`VaultHandle::sign_es256`), the WebSocket subscription a JWT without `uri`. The key
  check reads `/key_permissions` and refuses `can_trade` or `can_transfer`. Fills carry no realized result, so the
  adapter replays them at average cost (spot cannot go short: sells of coins bought before the replay are left out;
  coin-quoted pairs, reversals and corrections are skipped) and keeps the replay in its key-value store
  (`coinbase/book/<account>`); if the store lacks fills the replay handed over, it starts again from the first
  fill. Funding of perpetual-style futures is not listed per payment by the API, so it is not imported.
  International (INTX) perpetuals moved to a separate gateway in 2026 and are not read.
- Kraken Futures (`exchange.kraken`): perpetual (`PF_`) and fixed-maturity (`FF_`) contracts: positions with the
  ticker's mark price, stops, orders, equity (`flex.portfolioValue`), executions with Kraken's realized result and
  fee (history API, `continuationToken`), funding and liquidation fees from the account log. Requests are signed
  `Authent = base64(HMAC-SHA512(base64-decode(secret), SHA-256(postData + nonce + path)))`, path without
  `/derivatives`, HMAC in the vault (`VaultHandle::sign_hmac_sha512_b64key`); the stream's challenge is signed the
  same way. The key check reads `/api/auth/v1/api-keys/v3/check` and refuses any key whose general permission is
  not `READ_ONLY` or whose transfer permission is not `NO_ACCESS`. Legacy inverse (`PI_`, `FI_`) markets and Kraken
  spot are not read.
- tastytrade (`exchange.tastytrade`, Beta; the first stock broker): US stock and ETF positions (shares, the API's
  mark), stop and stop-limit orders that close a position (a bracket's `Contingent` stop does not count), open orders,
  net liquidating value, and stock trades (`/accounts/{n}/transactions`, paged, `type=Trade`,
  `instrument-type=Equity`) replayed at average cost like Coinbase (`tastytrade/book/<account>`; the generic
  `sealpilot_exchange::book::Book`). OAuth 2.0: the stored fields are the account number (key), the OAuth client
  secret (secret) and a personal grant's refresh token (passphrase); the kernel mints the 15-minute access token
  (`SecretPlacement::OAuth2Bearer`) and every API request asks for scope `read`. The key check refuses a grant whose
  token carries `trade`, or for which the token endpoint issues a `trade`-only token, and a grant it cannot confirm
  either way (`scope_unverified`); the account number must be listed by `/customers/me/accounts`. Production is tried
  first, then the sandbox (`tastytrade_sandbox`). No private stream (polled every pass), no candles, no funding or
  liquidation; options, futures and corporate actions are not read.

Notes learned the hard way:
- OKX blocks requests without a User-Agent (Cloudflare 1010); WebSocket port 8443 is being retired (use 443);
  algo-order channels live on `/ws/v5/business`.
- Kraken's WebSocket v1 (`wss://futures.kraken.com/ws/v1`) is deprecated (works until 1 March 2027) and drops a
  connection with no frame from the client for 60 s: the stream pings every 30 s (`WsConn::ping`).
- Binance returns HTTP 451 to US IPs (Bybit, Gate and Hyperliquid refuse some locations too). PM conditional-order
  endpoints return 404 since 2026-04; use `/papi/v1/um/algo/openAlgoOrders`. Async downloads are rate-limited per
  month: request once, never retry blindly.

### Notifications

Telegram bot, Discord webhook, email (SMTP), Resend, browser push (Web Push / VAPID; on phones, after adding the page
to the home screen), and WeChat through a WeCom (企业微信) group robot webhook, ServerChan (Server酱) or PushPlus.
Personal WeChat has no official bot API, so these relays are the supported routes. Channels receive the alert text
only.

### Web UI

- First run: enter the setup token printed in the server log and create the admin password; with no account yet,
  the app opens the Accounts page.
- Live: open positions with stop coverage and risk, open orders, today's result, alerts and the day's closes.
- Rules (from `rules.core`) and custom rules (from `rules.custom`), Channels (add, test, enable, and the pipeline
  self-test). The sidebar footer shows whether monitoring is running.
- Dashboard: KPI tiles, equity curve, monthly bars, biggest losses, hold-time and instrument breakdowns, rule cost
  table. Trades: filterable list; each trade shows its fills, chart, rule tags, notes and plan.
- Trial, AI, Accounts.
- Plugins: installed plugins (enable, configure, permissions, rollback, uninstall), the Backups card (last success,
  size, destination, next run, "Back up now", settings) and the Market tab.

### Security

- Binds to `127.0.0.1:8080` by default (`SEALPILOT_BIND`); the Docker image listens on all interfaces inside the
  container and `docker-compose.yml` publishes it on `127.0.0.1` only. Expose it through your own reverse proxy with
  HTTPS, or a tunnel.
- Session cookie: HttpOnly, SameSite=Strict; Secure when `SEALPILOT_SECURE_COOKIE` is set (do so behind HTTPS).
  Failed logins are rate-limited.
- No secrets in logs; API responses never return stored secrets.
- Plugins: every kernel call is checked against the manifest's permissions and audited; outbound requests are https
  to listed hosts only, with private and loopback addresses refused after DNS; third-party packages are installed
  only after hash, signature and import checks.

## Roadmap

Done: skeleton, history and dashboard, live monitor and alerts, browser push, daily report, journal, trial periods,
AI features, encrypted backups; the plugin kernel, WASM host, `sp-plugin`, signed packages and the browser sandbox (RFC 0001 P1–P3,
P5–P7 and most of P4).

Next:

- [ ] Deliver alerts through the `notify.*` plugins ([notify-wiring](docs/rfc/notes/notify-wiring.md)).
- [ ] Run the live monitor's rule checks through `live.pass@1` and the rules engines
      ([rules-wiring](docs/rfc/notes/rules-wiring.md)).
- [ ] Exchanges, history sync, trial and benchmark as plugins (RFC 0001 P4), checked by the
      [golden tests](docs/rfc/notes/golden-trading.md).
- [ ] Public marketplace repository, signing key and index ([market/docs/go-live.md](market/docs/go-live.md)).
- [ ] First tagged release (images on a registry, upgrade notes).
