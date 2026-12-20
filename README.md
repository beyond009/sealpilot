<div align="center">

# SealPilot

**A self-hosted trading journal and risk monitor for crypto futures traders.**
Your whole trading history as a dashboard, live alerts when you break your own rules, and a daily report,
on your own server, with read-only keys that never leave it.

English · [简体中文](README.zh-CN.md) · [Live demo](https://app.sealpilot.org)

[![Deploy on Railway](https://railway.com/button.svg)](https://railway.com/new/template/gHUcG5?utm_medium=integration&utm_source=button&utm_campaign=sealpilot)
&nbsp;
[![CI](https://github.com/beyond009/sealpilot/actions/workflows/ci.yml/badge.svg)](https://github.com/beyond009/sealpilot/actions/workflows/ci.yml)
&nbsp;
[![License: AGPL-3.0, SDK Apache-2.0](https://img.shields.io/badge/license-AGPL--3.0%20%7C%20SDK%20Apache--2.0-blue.svg)](#license)

</div>

---

## Contents

- [Why](#why)
- [Screenshots](#screenshots)
- [Features](#features)
- [Quick start](#quick-start): [Docker](#docker) · [Railway](#railway) · [From source](#from-source)
- [First steps](#first-steps)
- [Configuration](#configuration)
- [Security model](#security-model)
- [Plugin architecture](#plugin-architecture)
- [Writing a plugin](#writing-a-plugin)
- [Marketplace](#marketplace)
- [Roadmap](#roadmap)
- [Contributing](#contributing)
- [License](#license)

## Why

SealPilot is for people who trade perpetual futures on one or more exchanges, set themselves rules (a loss limit, a
stop on every position, no adding to losers) and want something that notices when they break them, then shows what
it cost.

It is self-hosted because the inputs are sensitive: API keys and your complete trading record. SealPilot runs as one
binary with one SQLite file on a server you control. It only ever reads from exchanges, sends nothing anywhere you did
not configure, and has no telemetry. If you turn on the AI features, the model sees trade data with account labels
removed and never sees a key.

> **Status: early development.** The features below work; expect rough edges. The code is being re-organised around
> a plugin kernel ([RFC 0001](docs/rfc/0001-plugins.md)); see the [roadmap](#roadmap).

## Screenshots

The [live demo](https://app.sealpilot.org) runs entirely in your browser on made-up trades.

| | Light | Dark |
| --- | --- | --- |
| Live | <img src="docs/images/live-en-light.webp" width="400" alt="Live page, light"> | <img src="docs/images/live-en-dark.webp" width="400" alt="Live page, dark"> |
| Dashboard | <img src="docs/images/dashboard-en-light.webp" width="400" alt="Dashboard, light"> | <img src="docs/images/dashboard-en-dark.webp" width="400" alt="Dashboard, dark"> |
| AI | <img src="docs/images/ai-en-light.webp" width="400" alt="AI page, light"> | <img src="docs/images/ai-en-dark.webp" width="400" alt="AI page, dark"> |
| Plugins | <img src="docs/images/plugins-en-light.webp" width="400" alt="Installed plugins, light"> | <img src="docs/images/plugins-en-dark.webp" width="400" alt="Installed plugins, dark"> |
| Market (demo index) | <img src="docs/images/market-en-light.webp" width="400" alt="Market tab, light"> | <img src="docs/images/market-en-dark.webp" width="400" alt="Market tab, dark"> |

## Features

SealPilot is a small core plus plugins. Every plugin can be switched on and off at run time without a restart.

### Core

| | |
| --- | --- |
| **Accounts** | OKX, Binance Portfolio Margin, Binance USDⓈ-M futures, Bybit unified accounts, Gate USDT futures, Bitget USDT-M futures (classic and unified accounts), Deribit BTC/ETH perpetuals and futures (inverse and USDC-settled; options positions show in Live, read-only), Hyperliquid (wallet address only, no key), Coinbase Advanced Trade (US futures, perpetual-style included, and USD spot fills), Kraken Futures (perpetual and fixed-maturity). Keys that can trade or withdraw are refused. Binance and Bybit refuse servers in the US. |
| **History dashboard** | Closed trades are synced every hour: cumulative and monthly result, largest losses, holding time, long vs short, instruments, costs, and a sortable trade list. Every trade is checked against your rules, so you see what breaking each one cost. |
| **Rules** | Per-trade loss limit, total risk limit, daily loss limit, longest hold, most positions in one direction, pause after a win, required stop, no adding to losers. Each can be switched off. |
| **Custom rules** | Your own rules in JavaScript, written by hand or with any AI from [the specification](docs/custom-rules.md). Test a rule on past trades before turning it on. Rules run in a sandbox and can only read and alert. |
| **Live monitor** | Positions, stops and orders are read once a minute, and at once when the exchange's private stream reports an order, a stop change or a liquidation risk. |
| **Journal and trial** | Notes, tags and a plan (with its stop) per trade; trial periods that score a stretch of trading on execution and results before you size up. |
| **Daily report** | At a time you choose: the day's realized result, closed trades and the rules they broke, positions without a full stop, the day's alerts. |
| **Kernel** | Identity, sealed secrets, storage, the trade data, events, permissions and an audit log, shared by every plugin. |

Exchanges, history sync and trial are still part of the core, and the live monitor still runs the rule checks and
delivers alerts itself; they move onto plugins next (see [roadmap](#roadmap)).

### Built-in plugins

| group | plugins |
| --- | --- |
| **Notifications** | Telegram, Discord, email (SMTP), Resend, WeCom group robot, ServerChan, PushPlus, Web Push to browsers and phones |
| **Model providers** | OpenAI-compatible (OpenAI, DeepSeek, Qwen, Kimi, GLM, OpenRouter and most gateways), Anthropic, Google Gemini. You bring the key. |
| **AI features** | Ask your history, trade review, tailor rules, daily report note, weekly review, advice after an alert, "been here before" (similar past trades), state of mind check-in |
| **MCP** | An MCP server so outside agents can read your trading history, off until you create an access token |
| **Health** | Sleep, HRV, resting heart rate and steps from an iPhone Shortcut, for the state-of-mind feature |

Each AI feature stays off until you add a model provider and turn it on. Third-party plugins (WASM, sandboxed) can be installed from
signed packages; see [Writing a plugin](#writing-a-plugin).

<details>
<summary>How far back the history goes</summary>

- OKX keeps all closed positions; fill details (adds, maker/taker) go back three months.
- Binance's API keeps about six months of fills. For older years use **Download full history** (Binance prepares a
  file per year and allows only a few such requests a month; SealPilot asks once per year and never retries) or
  **Import files** with history files you exported from the website.
- Bitget's API keeps 90 days of fills, funding and closed positions; the first sync reads those 90 days. Classic
  accounts use Bitget's closed positions (with their fees and funding); unified accounts are rebuilt from fills.
- Deribit: the first sync reads a year of futures trades, deliveries and perpetual funding, in USD at the index price
  of each trade (coin-margined results and fees are paid in BTC or ETH).
- Deribit options are not in the history yet: SealPilot's trades have no option type (strike, expiry, premium), so
  options show only as open positions in Live, read-only, and their trades are left out of the dashboard (they do
  count in the day's realized result for the daily loss limit; perpetuals and futures are complete).

</details>

## Quick start

Pick a server in a region your exchanges serve: **Binance answers HTTP 451 to US addresses.**

### Docker

```bash
git clone https://github.com/beyond009/sealpilot.git && cd sealpilot
docker compose up -d --build
docker compose logs sealpilot | grep "setup token"
```

Open `http://127.0.0.1:8080`, enter the setup token from the log and choose the admin password.

- The UI listens on `127.0.0.1` only. **No domain is needed**: use an ssh tunnel
  (`ssh -L 8080:127.0.0.1:8080 your-server`) or Tailscale, or a reverse proxy with HTTPS on your own domain.
  The phone app needs HTTPS. All the options: [docs/deploy.md](docs/deploy.md#reaching-the-ui-do-you-need-a-domain).
- `data/` holds the database; `secrets/master.key` encrypts the stored API keys and channel tokens.
  **Back up both, separately.**
- `docker-compose.yml` sets `TZ`; change it to your own time zone.
- The container starts as root only to give `data/` and `secrets/` to its `sealpilot` user, then runs the server as
  that user. Run commands in it as that user too: `docker compose exec -u sealpilot sealpilot sealpilot backup`.

### Railway

1. Click **Deploy on Railway** above. The template builds the Docker image and sets up:
   - a volume at `/app/data` for the database,
   - a generated `SEALPILOT_MASTER_KEY` variable that encrypts your stored keys,
   - HTTPS on a `*.up.railway.app` domain.
2. Before the first deploy, set the service's region to **EU West (Amsterdam)** or **Southeast Asia (Singapore)**
   if you use Binance (Settings → Deploy → Regions): Binance refuses US addresses.
3. When the deploy is up, open **Deploy Logs**, find the line with `setup token`, open the service's domain and
   enter the token to choose the admin password.

- **Back up `SEALPILOT_MASTER_KEY`** (Variables tab) in your password manager and never change it. Without it, the
  stored API keys and channel tokens cannot be read, even with the database.
- **Backups:** turn on Railway's volume backups (Backups tab) and SealPilot's encrypted backups to a private GitHub
  repository (**Plugins → Backups**).
- **Exchange IP binding** needs a static outbound IP, which Railway offers on the Pro plan (Settings → Networking →
  Enable Static IPs; add every address it lists). Otherwise the address changes between deploys: leave the key's IP
  list empty (the key stays read-only either way).
- **Updates:** Railway offers new versions of the template when you open the project; applying one rebuilds and
  restarts the service, with a few seconds offline.

Details, including restoring a backup on Railway: [docs/railway.md](docs/railway.md).

### From source

Needs Rust (stable) and Node.js 22 or later.

```bash
git clone https://github.com/beyond009/sealpilot.git && cd sealpilot
(cd web && npm ci && npm run build)     # the server embeds web/dist
cargo run --release -p sealpilot        # listens on 127.0.0.1:8080; prints the setup token
```

The database goes to `./data` and the master key to `./secrets/master.key` unless configured otherwise.

## First steps

1. **Add an exchange account** with a key that has **read permission only**:
   - OKX: API → Create API key → permission "Read" only → IP allowlist.
   - Binance: API Management → Create API → only "Enable Reading" → restrict access to trusted IPs.
   - Bitget: API Management → Create API key → System-generated → set a passphrase → permissions "Read-only" →
     bind the server's IP. Classic and unified accounts both work.
   - Deribit: Account → API → Add new key (Deribit-generated) → scopes Account "Read" and Trade "Read", nothing
     "Read + Write" → IP whitelist: the server's IP. Enter the Client ID and Client Secret.
2. **Set your rules**, the time zone of your trading day and the alert language.
3. **Add an alert channel** and send a test message.
4. Optionally, **add a model provider** under AI to turn on the AI features.

A key can also be piped in from the server's shell, so it never appears in the command line or history. It runs the
same read-only check and first sync as the web form; use the same environment as the service:

```bash
printf 'KEY=...\nSECRET=...\nPASSPHRASE=...\n' | sealpilot add-account okx "OKX"
```

Web Push needs the page served over HTTPS (or opened on localhost); on iPhone, add it to the home screen first.

### Install on a phone

SealPilot installs as an app (PWA). On iPhone or iPad: Safari → Share → Add to Home Screen. On Android, Chrome,
Edge and desktop: the browser's install prompt, or **Install app** in the app (the sidebar, or More in the installed
app), which also shows the steps for each platform. The installed app has bottom tabs (Live, Trades, AI, More),
opens with no network and then shows the last Live, Dashboard and Trades data kept on the device, marked
"offline, data from HH:MM" and read-only (kept up to 3 days, removed on sign-out; sign-in, keys, push devices and
channels are never cached). A new build is offered as "new version available"; notifications on iPhone need iOS
16.4 or later and the home-screen app.

## Configuration

| Variable | Default | |
| --- | --- | --- |
| `SEALPILOT_BIND` | `127.0.0.1:8080` | Address to listen on (`0.0.0.0:8080` in the Docker image). |
| `SEALPILOT_DATA_DIR` | `data` | Folder of the SQLite database and installed plugins (`/app/data` in the Docker image). |
| `SEALPILOT_MASTER_KEY` | — | The master key itself: base64 of 32 bytes, or 64 hex digits. Takes precedence over the file. |
| `SEALPILOT_MASTER_KEY_FILE` | `secrets/master.key` | Used when `SEALPILOT_MASTER_KEY` is unset; created on first start (mode 600). |
| `SEALPILOT_SECURE_COOKIE` | `false` | Set `true` when served over HTTPS. |
| `SEALPILOT_BACKUP_DIR` | `<data dir>/backups` | Where encrypted backups are written ([docs/deploy.md](docs/deploy.md#encrypted-backups)). |
| `SEALPILOT_SOURCE_URL` | the GitHub repository | Where the app's "Source code" link points (AGPL-3.0). Set it to your source if you run a modified version. |

Everything else (rules, channels, model providers, plugins, the marketplace index address, trusted signing keys) is
set in the web UI and stored in the database.

## Security model

- **Read-only.** Exchange clients implement read endpoints only. Keys with trade, transfer or withdrawal permission
  are refused when added. There is no order-placing API in the kernel and no permission that could grant one.
- **Sealed secrets.** API keys, channel tokens and model keys are sealed with AES-256-GCM under the master key, bound
  to their row. They are opened only inside the kernel at the moment of use.
- **Secrets never enter a plugin.** The kernel signs exchange requests and places tokens into outgoing requests
  itself; it checks the destination after placing the secret and scrubs echoes from responses.
- **Nothing secret goes to a model.** Every model request passes the kernel's privacy filter, which replaces account
  labels with neutral names and refuses anything that looks like a stored secret. Plugins cannot bypass it.
- **Plugin sandbox.** Third-party plugins are WebAssembly components with no WASI, a 2 s deadline and a 64 MiB memory
  cap per call. Every host call is checked against the permissions in the plugin's manifest, which you approve at
  install; network access is https to listed hosts only, with private and loopback addresses refused. Their browser
  parts run in an opaque-origin `<iframe sandbox="allow-scripts">` with no network, behind a permission-checked bridge.
- **Signed packages.** A plugin package is installed only if its signature verifies against the marketplace key or a
  key you added yourself; hashes, the manifest and the WASM imports are checked before anything is written.
- **The app.** One admin account, argon2 password hash, HttpOnly SameSite=Strict session cookie, failed-login limit,
  strict Content-Security-Policy, **no telemetry**.

Report vulnerabilities privately: see [SECURITY.md](SECURITY.md).

## Plugin architecture

```mermaid
flowchart LR
  subgraph app["sealpilot (one process)"]
    direction LR
    kernel["Kernel<br/>identity · vault · storage<br/>trade data · events<br/>permissions · audit · LLM gateway"]
    builtin["Built-in plugins<br/>(Rust, linked in)<br/>notify.* · llm.* · ai.* · mcp · health"]
    wasm["WASM host<br/>(wasmtime, no WASI)"]
    proc["Process bridge<br/>(JSON-RPC, dev mode)"]
    builtin --> kernel
    wasm --> kernel
    proc --> kernel
  end
  third["Third-party plugin<br/>.spx: component + manifest<br/>+ browser bundle"] --> wasm
  ext["Your own program"] --> proc
  ui["Web UI<br/>slots: in-page for official,<br/>sandboxed iframe for others"] <--> app
  kernel --> ex["Exchanges (read-only)"]
  kernel --> net["Allowed hosts only"]
```

- **Kernel**: owns identity, secrets, storage, the trade data plane, events, permissions and audit. A plugin gets a
  `Ctx`; everything it registers (routes, timers, listeners, services, UI slots) is an effect undone when it stops.
- **Three kinds of plugin, one permission model**: built-in Rust (official, in this repo), WASM components (anyone,
  sandboxed) and external processes (developer mode only, not sandboxed).
- **Manifest** (`plugin.toml`): id, version, kind, permissions such as `read:trades`, `net:api.example.com`,
  `llm:use`, `ui:dashboard.card`, events listened to and emitted, services provided.
- **Browser part**: `definePlugin({ apply(ctx) { ctx.slots.register(...) } })` with
  [`@sealpilot/plugin-client`](web/packages/plugin-client/README.md).

The full design is [RFC 0001](docs/rfc/0001-plugins.md).

## Writing a plugin

```bash
cargo install --path crates/sp-plugin --features wasm
sp-plugin new acme.heatmap --world analyzer
cd acme-heatmap && cargo generate-lockfile
sp-plugin build . && sp-plugin lint .
sp-plugin pack . -o acme.heatmap-0.1.0.spx && sp-plugin test acme.heatmap-0.1.0.spx
```

Step by step, with the WASM guest SDK, the iframe UI, permissions and installing with your own signing key:
[docs/plugins/getting-started.md](docs/plugins/getting-started.md). Examples are in
[plugins-examples/](plugins-examples/). For a quick prototype in any language, see the
[process plugin protocol](docs/plugins/process-protocol.md).

## Marketplace

**Coming soon.** The pipeline is built: a public marketplace repository where a plugin is listed by a pull request
pinned to a commit, rebuilt reproducibly by CI, checked (WASM imports, `cargo-deny`, a hostile-behaviour suite, a
privacy probe, a permission diff), reviewed by people and signed. SealPilot fetches the index only when you open the
Market tab. The marketplace repository and its signing key exist but are not public yet, so a real install's Market
tab says so; the screenshot above uses the demo's sample index. The template and the review rules are in [market/](market/README.md).

## Roadmap

Following the phases in [RFC 0001](docs/rfc/0001-plugins.md#13-phases-and-acceptance):

- [x] Kernel, effects, services, events, storage namespaces, audit
- [x] Model providers, AI features, MCP, health and the journal (notes, tags, plans) as built-in plugins
- [x] Rules engines (`rules.core`, `rules.custom`) and notification channels (`notify.*`) as built-in plugins
- [x] WASM host, guest SDK, `sp-plugin`, signed `.spx` packages, process plugins, browser sandbox
- [ ] Live monitor and alert delivery running through the rules and notification plugins
- [ ] Exchanges, trial and history sync as plugins
- [ ] Re-check stored keys for read-only permissions on every start (today: when a key is added)
- [ ] Public marketplace repository, signing key and index
- [ ] More exchanges and more AI tools as WASM plugins

## Contributing

Issues and pull requests are welcome; read [CONTRIBUTING.md](CONTRIBUTING.md) first. Plugins go to the marketplace
repository, not here. Please follow the [Code of Conduct](CODE_OF_CONDUCT.md). Changes are listed in
[CHANGELOG.md](CHANGELOG.md).

## License

SealPilot is free software with two licences:

- **The app** (the server, the kernel, the built-in plugins and the web app) is under the
  [GNU Affero General Public License v3.0](LICENSE) (`AGPL-3.0-only`). Use it, change it and run it for yourself
  freely. If you **offer SealPilot to other people as a network service**, a modified version included, you must
  offer those users the corresponding source of what you run. The app links to its source on the sign-in page; if you
  run a modified version, point `SEALPILOT_SOURCE_URL` at your source.
- **The plugin SDK** (`sp-plugin`, the guest SDK `crates/plugin-guest`, the WIT package `wit/`,
  `@sealpilot/plugin-client`, `@sealpilot/ui`, the examples in `plugins-examples/` and the marketplace template in
  `market/`) is under the [Apache License 2.0](LICENSE-APACHE). Plugins that talk to the kernel only through the
  WIT/SDK interface are not derivative works of the core under this split: **plugin authors choose their own
  licence.**

Details, and which licence each directory has: [docs/licensing.md](docs/licensing.md). Fonts, logos, trademarks and
dependencies: [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Exchange names and logos belong to their owners and
are used only to identify the venues SealPilot supports.
