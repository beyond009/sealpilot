# Changelog

All notable changes to SealPilot are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). SealPilot has no tagged releases yet.

## [Unreleased]

### Added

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
- **WASM plugins**: a wasmtime host for the `sealpilot:plugin@0.1.0` WIT package (no WASI, time and memory limits,
  permission-checked imports), the `sealpilot-plugin` guest SDK, and examples in `plugins-examples/`.
- **`sp-plugin`** CLI: `new`, `build` (reproducible), `lint`, `inspect`, `pack`, `test` (hostile-behaviour suite and
  privacy probe), `keygen`, `sign`, `verify`, `diff-perms`, and marketplace index and revocation tools.
- **Signed `.spx` packages**: install with permission consent, upgrade, one-step rollback, uninstall, `plugins.lock`,
  developer signing keys.
- **Process plugins** in developer mode over JSON-RPC ([protocol](docs/plugins/process-protocol.md)).
- **Browser plugins**: `@sealpilot/plugin-client` with UI slots; third-party UI runs in a sandboxed opaque-origin
  iframe behind a permission-checked bridge. `@sealpilot/ui` shared components.
- **Plugins page** with an Installed tab and a Market tab, and the marketplace repository template in `market/`
  (the public marketplace is not live yet).
- Open-source project files: contributing guide, security policy, code of conduct, issue and pull request templates,
  plugin getting-started guide, refreshed READMEs and screenshots.

### Changed

- Notifications, model providers, AI features, MCP and iPhone Health moved from the app into built-in plugins. Stored
  channels, keys and settings are used in place; no data migration is needed.

### Before the plugin architecture

The first versions provided read-only exchange accounts (OKX, Binance, Bybit, Gate, Hyperliquid), the history
dashboard, built-in and JavaScript custom rules, the live monitor, alerts, the daily report, the journal, trial
periods, and Docker and Railway deployment. They were not released separately.
