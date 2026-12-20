# Changelog

All notable changes to SealPilot are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). SealPilot has no tagged releases yet.

## [Unreleased]

### Added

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

### Before the plugin architecture

The first versions provided read-only exchange accounts (OKX, Binance, Bybit, Gate, Hyperliquid), the history
dashboard, built-in and JavaScript custom rules, the live monitor, alerts, the daily report, the journal, trial
periods, and Docker and Railway deployment. They were not released separately.
