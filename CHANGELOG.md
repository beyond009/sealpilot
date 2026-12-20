# Changelog

All notable changes to SealPilot are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/).

## [Unreleased]

Nothing yet.

## [0.1.2] - 2026-12-20

### Added

- **Linux aarch64 binaries** in every release (`sealpilot-linux-aarch64`, built on a native arm64 runner);
  `scripts/deploy.sh --release` picks the asset matching the server's `uname -m`.
- **tastytrade accounts** (`exchange.tastytrade`, Beta), the first stock broker: US stock and ETF positions, stops,
  orders, account value and trade history, with an OAuth application that has only the `read` scope (refused if it
  can trade). The kernel mints and attaches the OAuth access token, so the plugin never sees the client secret, the
  refresh token or the token. Sandbox credentials work too. [Setup](docs/tastytrade.md).
- The accounts API marks accounts that have no history to sync (`no_sync`), and the Live page shows accounts that have no private
  stream as read every minute.

### Changed

- **Kraken Futures live stream moved to Kraken's unified WebSocket** ahead of the legacy feed's shutdown on 2027-03-01.
  The new stream needs a second Kraken key with "WebSocket interface" enabled; without it, accounts fall back to
  polling every 60 s. Existing Kraken accounts must be re-added with the new key. Details in
  [docs/kraken-websocket.md](docs/kraken-websocket.md).
- End-to-end tests can run against a mock exchange (cargo feature `e2e-mock`, off by default; release builds and the
  Docker image refuse to contain it).

### Security

- Bundled SQLite updated to 3.54 (`libsqlite3-sys` 0.40, through sqlx 0.9), fixing RUSTSEC-2026-0459
  (CVE-2026-119375, stale page-cache bytes with a mismatched `-wal` file).
- `curve25519-dalek` 5.1 (through `ed25519-dalek` 3) replaces 4.1.3, flagged by RUSTSEC-2026-0620. SealPilot was
  not affected: that bug needs the AVX-512 backend, which stable Rust builds of 4.x never select.
- The `rsa` crate below 0.10 (Marvin attack, GHSA-c38w-74pg-36hr) is gone from `Cargo.lock`. It came only through
  sqlx-mysql 0.8, which was never compiled.
- Time zones (the daily cut of rules set to a named zone) now use jiff's bundled tz database instead of the
  unmaintained `chrono-tz` (last tz data from 2025). `chrono` stays for now, listed in `deny.toml` with its reason.
  The `audit` workflow's advisory check now blocks.

## [0.1.1] - 2026-12-20

### Fixed

- The Docker image builds again: `tools/ai-eval` had joined the workspace but was missing from the build context, so
  the 0.1.0 image (and Railway builds from `main`) failed. The image workflow now also runs on pull requests that
  change `Cargo.toml`. The container image `ghcr.io/beyond009/sealpilot` is published from this release on, for
  linux/amd64 and linux/arm64.

### Changed

- API-key check problems carry stable codes and are shown in the app's language (English or Chinese), with each
  exchange's own advice; alerts use the alert language. Old stored problems still show as they were.
- README rewritten for the public launch, in English and Chinese, with screenshots; Docker details moved to
  [docs/deploy.md](docs/deploy.md).

## [0.1.0] - 2026-12-20

The first public release. SealPilot is a self-hosted trading journal and risk monitor for crypto futures traders: it
reads your accounts with read-only keys, turns the whole history into a dashboard, watches live positions against
rules you set, alerts you on the channels you choose and writes a daily report, all on your own server.

### Highlights

- **Nine exchanges, read-only**: OKX, Binance, Bybit, Gate, Hyperliquid, Bitget, Deribit, Coinbase Advanced Trade and
  Kraken Futures. Keys that can trade, transfer or withdraw are refused when added and re-checked every day; there is
  no order API anywhere in the code.
- **History and journal**: incremental history sync with real fees and funding, CSV/XLSX import and export, a
  dashboard with statistics and rule costs, trade notes, tags and plans, yearly summaries and a printable review.
- **Live monitor and alerts**: positions, stops and orders once a minute and from private streams, built-in and
  JavaScript custom rules, alerts in Chinese or English over Telegram, Discord, WeCom, ServerChan, PushPlus, Resend,
  email and Web Push, a monitoring watchdog, a pipeline self-test and a public health endpoint for an outside
  heartbeat.
- **AI features, opt-in**: chat, reviews, coaching, daily and weekly reports and alert advice through your own model
  provider (OpenAI-compatible, Anthropic, Gemini), with a privacy filter that strips account labels and refuses
  secrets; an MCP server for outside agents, off until you create a token.
- **Plugins everywhere**: a small kernel that owns identity, sealed secrets, storage, events, permissions and audit;
  everything else, built-in features included, is a plugin. Third-party plugins are WebAssembly components in a
  sandbox (no WASI, time and memory limits, permission-checked imports) with sandboxed browser UI, signed `.spx`
  packages, and the `sp-plugin` CLI to scaffold, build reproducibly, lint, test, pack and sign them.
- **Self-hosting**: one binary with the web UI embedded, Docker, Railway, a systemd guide with one-command upgrades
  and automatic rollback, encrypted offsite backups (age) with verified restore, and an installable app (PWA) that
  keeps the last data readable offline.

### Licence

- SealPilot is open source: the core (server, kernel, built-in plugins, web app) under **AGPL-3.0-only**, the plugin
  SDK (`sp-plugin`, the guest SDK, the WIT package, `@sealpilot/plugin-client`, `@sealpilot/ui`, the examples and
  the marketplace template) under **Apache-2.0**, so plugin authors choose their own licence
  ([docs/licensing.md](docs/licensing.md)). The app links to its source (`SEALPILOT_SOURCE_URL`), third-party
  notices are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md), and every release carries the licence texts of
  the Rust crates in the binary. Contributions are signed off under the DCO.

### Known issues

- RustSec advisories open at the time of this draft: `zip` 2.6 (extraction advisories RUSTSEC-2026-0367, -0368,
  -0369, -0429, -0545, -0548; SealPilot reads Binance history archives with it), `libsqlite3-sys` (bundled SQLite,
  RUSTSEC-2026-0459), and `chrono`/`chrono-tz` reported unmaintained (RUSTSEC-2026-0543). `cargo deny check
  advisories` reports them; the `audit` workflow treats advisories as non-blocking until they are cleared.

### Added

- **Encrypted backups**: `sealpilot backup` and an opt-in daily run take an online snapshot of the database, compress
  it with zstd and encrypt it with age to the owner's public keys (the server never holds a key that opens one), with
  a manifest (version, schema, sha256, row counts). Kept locally (7 daily, 4 weekly, 6 monthly), optionally uploaded
  to a release in a private GitHub repository (fine-grained token, sealed, pruned by the same rule), or pulled over
  ssh with `scripts/pull-backup.sh`. `sealpilot restore --from <file> --identity <key>` checks the sha256, integrity
  and row counts (`--verify-only` changes nothing), refuses to replace a database without `--force`, and runs the
  migrations. A Backups card on the Plugins page; a failing run alerts once.
- **Monitoring health**: a pipeline self-test on the Channels page ("Send a test alert", optionally weekly) that
  sends a synthetic `[TEST]` trade through the rules engines, alert sink and every channel and shows each stage
  ticked or crossed, without storing anything; a watchdog that alerts once when no monitor pass completes for
  5 minutes or a stream is down for more than 10 (and once on recovery), with a status pill in the sidebar; and a
  public `GET /api/health` (`ok`, `monitor_age_s`, `version`) with a GitHub Actions heartbeat workflow
  (the `HEARTBEAT_URL` secret). iPhone Health's session view moved from `GET /api/health` to `GET /api/health/days`.
- **Browser end-to-end tests** (Playwright, `web/e2e`, [docs/testing.md](docs/testing.md)): every page in both
  languages and themes at desktop and phone width, the main flows, layout shift and visual baselines on the demo
  build; first-run setup, settings, plugins and Market against the real server binary. CI runs them.
- **Bitget and Deribit** (`exchange.bitget`, `exchange.deribit`), read-only like the others. Bitget: USDT-M
  perpetuals on classic and unified trading accounts (key, secret and passphrase; keys with trade or withdraw
  permission are refused). Deribit: BTC/ETH perpetuals and futures, coin-margined and USDC-settled, with inverse
  results converted to USD; options positions show in Live, read-only, and stay out of the trade history (the trade
  model has no option type yet) while counting in the day's realized result. Keys whose scope holds any `read_write` are refused. Both have positions, stops, orders,
  equity, history sync with real fees and funding, candles and private streams.
- **Installable app (PWA)**: manifest with icons, maskable icon, light and dark theme colours, shortcuts (Live,
  Trades, AI) and screenshots; iOS home-screen tags, launch images for every iPhone and iPad size (light and dark)
  and safe-area insets. A service worker (built with the app, `/sw.js`) precaches the shell, serves the last Live,
  Dashboard and Trades answers when offline (marked "offline, data from HH:MM", read-only, never sign-in, keys,
  push or channels), and offers "new version available, reload" when a new build lands. The installed app has
  bottom tabs and a More page (install steps per platform, notifications on this device with the iOS 16.4
  home-screen hint and a test, version and offline data), pull-to-refresh on Live, and larger touch targets.
  Push payloads carry the page a tap opens (a trade, a plan, or the alert log). The Rust server serves
  `/site.webmanifest` as `application/manifest+json`.
- **Import trades** (`import.csv`, [docs](docs/import-export.md)): CSV and XLSX files (up to 20 MB, 200,000 rows)
  from OKX, Binance (futures, spot, funding), Bybit, Gate, Bitget, SealPilot's own export and generic trade
  journals, and any other layout through a column mapping. A preview marks every row with a problem before
  anything is stored. Rows go into a new account of kind `manual` (no key, never synced) or an existing one;
  duplicates are recognised by trade id or content, so importing a file twice changes nothing. Round trips are
  rebuilt like the history sync builds them, and each import can be undone exactly. `write:trades` is now open to
  `import.csv` as well as `sync.history` (official plugins only).
- **Exports & reports** (`export.reports`): trades and fills as CSV or XLSX with filters (the fills file imports
  back to the same statistics), a yearly summary per coin (realized P&L, fees, funding; not tax advice) and a
  printable yearly review page (equity curve, monthly P&L, rule costs, best and worst trades, journal highlights).
  Everything is made on the server.
- **Coinbase and Kraken accounts** (`exchange.coinbase`, `exchange.kraken`): Coinbase Advanced Trade (US futures,
  perpetual-style included, and USD spot fills) and Kraken Futures (perpetual and fixed-maturity), read-only like
  the other exchanges: key check that refuses keys able to trade or move funds, positions, stops, orders, equity,
  fills with real fees, Kraken funding and liquidation fees, candles, private streams and history sync. The vault
  gained ES256 (Coinbase CDP keys) and base64-keyed HMAC-SHA512 (Kraken) signing, so neither private key reaches the
  plugin.

- **Key re-check**: every account's key is checked again on start and every 24 h (one at a time, spaced out), and
  on demand from its card. A key that gained trade or withdraw permission is marked `unsafe` (alert, red banner on
  Accounts and Live); a revoked key is marked `invalid` (alert once). Network errors are retried quietly.
- **Plugin architecture** ([RFC 0001](docs/rfc/0001-plugins.md)): a kernel that owns identity, sealed secrets,
  storage, the trade data, events, permissions and audit; everything else is a plugin that can be turned on and off
  without a restart.
  - Built-in Rust plugins registered at link time, with effects undone on disable and failure isolation.
  - Per-plugin storage namespaces and migrations, key-value store, settings, API routes and public hooks.
  - Kernel-mediated secrets: exchange signing, secret placement into requests, SMTP and Web Push, so plugins never
    see a key.
  - LLM gateway with a privacy filter that strips account labels and refuses secrets, for every model request.
- **Built-in plugins**: notification channels (`notify.*`), model providers (`llm.openai-compat`, `llm.anthropic`,
  `llm.gemini`), AI features (`ai.chat`, `ai.review`, `ai.coach`, `ai.daily`, `ai.weekly`, `ai.alert-advice`,
  `ai.precedent`, `ai.mind`), `mcp.server` and `health.ios-shortcut`.
- **Journal plugins**: `journal.notes` (trade notes and tags) and `journal.plans` (plans for open positions and their
  stops), with their editors as browser parts in the `trade.panel`, `live.section` and `live.position` slots. Other
  plugins read them only through the kernel's journal facade, which applies grants and masks account labels.
- **Rules engines as plugins**: `rules.core` (the default engine: every built-in rule, its settings and the Rules page)
  and `rules.custom` (the owner's JavaScript rules and their card). Engines listen to `live.pass@1`,
  `trade.closed@1` and `account.event@1` and emit `rule.broken@1`; any plugin providing `rules:<name>` can replace
  the default. `GET /api/rules/engines` lists the running engines, and the Live page warns when there is none.
- **Alerts in the reader's language**: stored alerts carry a message key and parameters (`msg_key`, `params`), so the
  Live page renders them in Chinese or English with the server's wording.
- **Kernel additions for trading**: the `ExchangeAdapter` and `HistorySync` services, `wss://` egress (`ctx.ws()`) with
  the same host and address checks as HTTPS and secrets placed into login frames by the kernel, HMAC-SHA512 signing
  and the public exchange key from the vault, `write:trades` (official `sync.history` only) behind a `TradeWriter`
  facade, `RuleSet@1` and the `RuleEngine` service, and the events `live.pass@1` and `account.event@1`
  ([notes](docs/rfc/notes/kernel-trading-additions.md)). The ids `sync.`, `trial.` and `bench.` are reserved.
- **Kernel hardening**:
  - trade events reach a plugin (server-side and in the browser stream) only for the accounts its `read:trades`
    grant covers; the browser event stream addresses each event to the plugins allowed to hear it;
  - plugin migrations may ship `NNNN_name.down.sql`; rolling a plugin back reverts the newer migrations, or asks the
    owner to keep the newer tables;
  - the SQLite authorizer allows a plugin's own implicit indexes and `ALTER TABLE` on its own tables;
  - secrets placed into JSON bodies and bearer headers are zeroized;
  - channel kinds describe their secret and public fields in the manifest (`[secrets]`), so a new channel needs no
    kernel change; `[provides] services = ["notify"]` only allows names in the plugin's own namespace;
  - a `health.link` service, so the state-of-mind card manages the iPhone Health link through its plugin.
- **Golden tests of the trading core**: six made-up accounts across five exchanges, run through history sync, file
  import, the journal views, the trial and benchmark and a scripted live day on a fixed clock, frozen as canonical JSON
  ([notes](docs/rfc/notes/golden-trading.md)).
- **WASM plugins**: a wasmtime host for the `sealpilot:plugin@0.1.0` WIT package (no WASI, time and memory limits,
  permission-checked imports), the `sealpilot-plugin` guest SDK, and examples in `plugins-examples/`.
- **`sp-plugin`** CLI: `new`, `build` (reproducible), `lint`, `inspect`, `pack`, `test` (hostile-behaviour suite and
  privacy probe), `keygen`, `sign`, `verify`, `diff-perms`, and marketplace index and revocation tools.
  - `sp-plugin new --sdk-path <dir>` takes the guest SDK from a local SealPilot checkout for development; `lint`
    warns about dependencies on a path outside the project (`build/path-dependency`).
  - `sp-plugin build` creates `client/package-lock.json` with `npm install` on a new project's first build, and
    `lint` reports a missing client lockfile (`client/lockfile`).
- **Signed `.spx` packages**: install with permission consent, upgrade, one-step rollback, uninstall, `plugins.lock`,
  developer signing keys.
- **Process plugins** in developer mode over JSON-RPC ([protocol](docs/plugins/process-protocol.md)).
- **Browser plugins**: `@sealpilot/plugin-client` with UI slots; third-party UI runs in a sandboxed opaque-origin
  iframe behind a permission-checked bridge. `@sealpilot/ui` shared components. A plugin's stylesheet ships with its
  browser part.
- **Plugins page** with an Installed tab and a Market tab, and the marketplace repository template in `market/`
  (the public marketplace is not live yet; [go-live steps](market/docs/go-live.md)).
- Open-source project files: contributing guide, security policy, code of conduct, issue and pull request templates,
  plugin getting-started guide, refreshed READMEs and screenshots.
- A "Source code (AGPL-3.0)" link on the sign-in and Plugins pages, set with `SEALPILOT_SOURCE_URL`.
- `scripts/deploy.sh --release <tag>` deploys a published GitHub Release to your own server (`DEPLOY_HOST`
  required; paths, unit and health URL configurable); [docs/deploy.md](docs/deploy.md) is a self-hosting guide.
- Public-repository CI: pinned actions, least-privilege tokens, `cargo deny` and `npm audit`, CodeQL, Dependabot,
  a DCO check, and `scripts/go-public/` for the repository settings.

### Changed

- Model providers, AI features, MCP, iPhone Health, trade notes, tags and plans moved from the app into built-in
  plugins. Stored keys, notes, plans and settings are used in place; no data migration is needed. The old journal
  API paths stay as aliases.
- The rule checks, rule costs, rule settings and alert texts moved into `rules.core`'s pure engine
  (`sealpilot-rules`); `sealpilot-core` re-exports it, so history and live results are unchanged. The live monitor
  still calls the engine directly; moving it onto `live.pass@1` is next
  ([notes](docs/rfc/notes/rules-wiring.md)).
- The notification channel plugins and the kernel facilities they need (row-level adoption of the `channels` table,
  secret placement, kernel SMTP and Web Push) are in place; the app still delivers alerts through its own channel
  code until delivery moves onto them ([notes](docs/rfc/notes/notify-wiring.md)).
- The exchange clients sign through a `Keys` interface and never hold the API secret; the OKX passphrase is attached
  by the transport.
- `sp-plugin new --client` writes `client/build.mjs`, which builds the browser part for the sandbox: shared modules
  (React, `@sealpilot/ui`, `@sealpilot/plugin-client`) come from the sandbox runtime and JSX uses the automatic
  runtime. The previous `esbuild --external` script left bare imports that a sandboxed frame cannot load.
- CI builds tests without debug info.
- **Container image**: dependencies are a cached layer (cargo-chef), so a code change rebuilds in under 2 minutes
  instead of 8; the image uses a `release-docker` profile (no cross-crate LTO, 16 codegen units, peak ~2 GB instead
  of ~10 GB); the build context is an allowlist (`.dockerignore`). The container starts as root only to give the data
  and secrets folders to its `sealpilot` user, then runs the server as that user (`RAILWAY_RUN_UID=0` is no longer
  needed). `.github/workflows/image.yml` builds amd64 and arm64 images and pushes them to GHCR on tags and manual
  runs. [docs/railway.md](docs/railway.md) covers regions, static IPs, backups, updates and the template settings.

### Fixed

- The Docker image builds again (the custom-rules spec and the web manifest were missing from the build), and its
  healthcheck passes (it needed bash, not sh).
- The server shuts down cleanly on SIGTERM (Docker, Railway, systemd): requests in flight finish (at most 5 s), plugins
  stop, the WAL is checkpointed and the database closed. Before, PID 1 in a container ignored SIGTERM until SIGKILL.
  The kernel no longer starts plugins again while it shuts down.
- A new install with no exchange account can open Rules, Channels, Plugins and the other pages; it no longer sends
  every page back to Accounts. Accounts still opens first on landing.
- The trade and dashboard filters (account, search, rule) have accessible names.
- The Market tab shows "the marketplace is not open yet" as a calm note, not a red load error; its folded cards lost
  an empty band under their title.

### Before the plugin architecture

The first versions provided read-only exchange accounts (OKX, Binance, Bybit, Gate, Hyperliquid), the history
dashboard, built-in and JavaScript custom rules, the live monitor, alerts, the daily report, the journal, trial
periods, and Docker and Railway deployment. They were not released separately.
