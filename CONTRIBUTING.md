# Contributing to SealPilot

Thanks for helping. This file covers the main repository: the server, the kernel, the built-in plugins, the web app
and `sp-plugin`. **Third-party plugins do not go here**: they are listed through pull requests to the marketplace
repository (see [docs/plugins/getting-started.md](docs/plugins/getting-started.md) and
[market/CONTRIBUTING.md](market/CONTRIBUTING.md)).

Security problems: do not open an issue; follow [SECURITY.md](SECURITY.md).

## Before you start

- For anything larger than a small fix, open an issue first so we can agree on the approach.
- Kernel API changes (the `Ctx`, events, permissions, the WIT package, the manifest) follow
  [RFC 0001](docs/rfc/0001-plugins.md). Propose them in an issue that names the section you want to change.
- SealPilot never places, changes or cancels orders. Pull requests adding trading capability will be closed.

## Development setup

Requirements: Rust stable (with `rustfmt` and `clippy`), Node.js 22 or later, and for WASM plugins the
`wasm32-unknown-unknown` target.

```bash
git clone https://github.com/beyond009/sealpilot.git && cd sealpilot
(cd web && npm ci && npm run build)     # the server embeds web/dist
cargo run -p sealpilot                  # http://127.0.0.1:8080, setup token in the log
(cd web && npm run dev)                 # UI with hot reload, proxies /api to :8080
```

A database and master key for development are created in `./data` and `./secrets`; both are git-ignored. Never use
real exchange keys in tests or fixtures. The web demo (`npm run build:demo`) runs on made-up data in the browser.

Layout:

| path | what |
| --- | --- |
| `crates/kernel` | plugin kernel: `Ctx`, effects, services, events, storage, permissions, vault, LLM gateway |
| `crates/sealpilot` | the app: HTTP, sync, monitor, installer, embeds the web build |
| `crates/core`, `crates/exchange` | trade model and statistics; read-only exchange clients |
| `crates/wasm-host`, `crates/plugin-guest`, `wit/` | WASM host, guest SDK, WIT package |
| `crates/sp-plugin` | plugin CLI: new, build, lint, pack, sign, verify, test |
| `plugins/` | built-in plugins (`notify.*`, `llm.*`, `ai.*`, `mcp.server`, `health.*`) |
| `plugins-examples/` | example WASM and process plugins (a separate workspace) |
| `web/` | React app, `@sealpilot/plugin-client`, `@sealpilot/ui` |
| `market/` | template for the marketplace repository |

## Checks

CI runs these; run them before you push:

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --all
(cd web && npm run build && npm test)
(cd plugins-examples && cargo test)
(cd web && npm run e2e:demo)              # browser tests on the demo build; see docs/testing.md
```

If you change the WIT package, the guest SDK or the example plugins, rebuild the WASM fixtures with
`scripts/build-wasm-plugins.sh` and commit them.

Install the leak check as a pre-commit hook:

```bash
ln -s ../../scripts/check-leaks.sh .git/hooks/pre-commit
```

It refuses commits whose added lines look like keys or tokens. Set `SEALPILOT_DENYLIST` to a file (outside the
repository) of words that must never be committed, such as your server names.

## Commits and pull requests

- One logical change per commit. Subject line in the imperative or as `area: what changed`, e.g.
  `kernel: refuse egress to private IPs after DNS` or `web: plugin market tab`; up to about 72 characters. The body
  says why, wrapped at 72–120 columns.
- Keep pull requests focused; fill in the template. Add or update tests for behaviour you change.
- User-facing text exists in English and Chinese (`web/src/i18n.ts`, plugin manifests, the READMEs). Update both.
- Add a line to [CHANGELOG.md](CHANGELOG.md) under *Unreleased* for user-visible changes.
- By contributing you agree that your contribution is licensed under the [MIT License](LICENSE).

## Built-in plugins

A new official plugin lives in `plugins/<name>/` with a `plugin.toml`, uses a reserved id prefix, and is linked into
`crates/sealpilot`. It must ask for the least permission it needs; reviewers check the manifest as closely as the code.
Ideas for plugins that do not need to be official are better built as WASM plugins for the marketplace.
