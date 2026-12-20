<div align="center">

<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/logo-horizontal-dark.svg">
    <img src="docs/brand/logo-horizontal-light.svg" alt="SealPilot" height="64">
  </picture>
</h1>

<h3>Your trading rules, watched while you trade.</h3>

**A self-hosted trading journal and risk monitor for crypto derivatives.**<br>
It runs on your own server, reads your exchanges with read-only keys, alerts you when you break your own rules,
and shows what breaking them cost.

[![CI](https://github.com/beyond009/sealpilot/actions/workflows/ci.yml/badge.svg)](https://github.com/beyond009/sealpilot/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/beyond009/sealpilot?sort=semver&label=release)](https://github.com/beyond009/sealpilot/releases)
[![License: AGPL-3.0, SDK Apache-2.0](https://img.shields.io/badge/license-AGPL--3.0%20%7C%20SDK%20Apache--2.0-blue.svg)](#license)
[![Container image on GHCR](https://img.shields.io/badge/image-ghcr.io-24344a?logo=docker&logoColor=white)](docs/railway.md#prebuilt-image)

**[Live demo](https://app.sealpilot.org)** · [Website](https://sealpilot.org) · [Docs](#documentation) · [Deploy](#quick-start)

English · [简体中文](README.zh-CN.md)

[![Deploy on Railway](https://railway.com/button.svg)](https://railway.com/new/template/gHUcG5?utm_medium=integration&utm_source=button&utm_campaign=sealpilot)

<br>

<a href="https://app.sealpilot.org">
  <img src="docs/images/readme/poster-en.webp" width="880" alt="SealPilot, self-hosted: the Live page watching positions on several exchanges (demo data, made-up trades)">
</a>

<sub>Every image here is from the demo build: made-up trades, no real account.</sub>

</div>

> [!NOTE]
> **Early days.** 0.1.0 is the first release. The features below work; expect rough edges, and see the
> [roadmap](#roadmap) for what is still moving.

## Why SealPilot

- **Your rules, watched live.** Set a loss limit, a stop on every position, no adding to losers, and five more. When
  an exchange's private stream reports a fill, a stop change or a liquidation risk, the check runs within seconds; a
  poll every minute backs it up. Alerts arrive on the channel you already read.
- **See what breaking a rule costs you.** Every closed trade is checked against your rules, so the dashboard puts a
  number on each habit: what the trades that broke it made or lost, next to the ones that broke none.
- **Read-only by design.** Keys that can trade, transfer or withdraw are refused when added and re-checked every
  24 hours. There is no order-placing API anywhere in the code, and no permission that could grant one.
- **Self-hosted, and light.** One Rust binary with the web UI inside, plus one SQLite file. About 44 MB of RAM on a
  running instance, so a small VPS is plenty. No telemetry, no account with us, nothing sent anywhere you did not
  configure.
- **AI only if you want it.** Every AI feature is off until you add a model provider: OpenAI-compatible (DeepSeek,
  Qwen, Kimi, GLM, OpenRouter…), Anthropic or Gemini, with your own key. Account labels are replaced before anything
  reaches the model, and stored keys never do.

## Screenshots

Try them yourself in the [live demo](https://app.sealpilot.org): it runs entirely in your browser on made-up trades.
The images follow your GitHub theme (light or dark).

<table>
  <tr>
    <td width="75%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/readme/live-en-dark.webp">
        <img src="docs/images/readme/live-en-light.webp" width="600" alt="Live: today's realized result against the daily loss limit, each account, open positions with stop coverage">
      </picture>
      <p align="center"><b>Live</b>: today's result against your daily limit, every account, and how well each position is covered by its stop.</p>
    </td>
    <td width="25%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/readme/phone-en-dark.webp">
        <img src="docs/images/readme/phone-en-light.webp" width="200" alt="The installed phone app on the Live tab">
      </picture>
      <p align="center"><b>Phone app</b>: installs from the browser, opens offline.</p>
    </td>
  </tr>
</table>

<table>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/readme/dashboard-en-dark.webp">
        <img src="docs/images/readme/dashboard-en-light.webp" width="420" alt="Dashboard: what breaking each rule cost">
      </picture>
      <p align="center"><b>Dashboard</b>: what breaking each rule cost.</p>
    </td>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/readme/ai-en-dark.webp">
        <img src="docs/images/readme/ai-en-light.webp" width="420" alt="AI chat answering where most losses came from, with a table of rule costs">
      </picture>
      <p align="center"><b>AI chat</b> (opt-in): ask your own history.</p>
    </td>
  </tr>
</table>

## Features

### Works with

<table>
  <tr>
    <td align="center" width="10%"><img src="docs/images/readme/ex-okx.png" width="40" height="40" alt=""><br><sub>OKX</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-binance.png" width="40" height="40" alt=""><br><sub>Binance</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-bybit.png" width="40" height="40" alt=""><br><sub>Bybit</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-gate.png" width="40" height="40" alt=""><br><sub>Gate</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-hyperliquid.png" width="40" height="40" alt=""><br><sub>Hyperliquid</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-bitget.png" width="40" height="40" alt=""><br><sub>Bitget<br>Beta</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-deribit.png" width="40" height="40" alt=""><br><sub>Deribit<br>Beta</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-coinbase.png" width="40" height="40" alt=""><br><sub>Coinbase<br>Beta</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-kraken.png" width="40" height="40" alt=""><br><sub>Kraken Futures<br>Beta</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-tastytrade.png" width="40" height="40" alt=""><br><sub>tastytrade<br>Beta</sub></td>
  </tr>
</table>

<sub>Exchange names and logos belong to their owners and are used only to identify the venues SealPilot supports.
Beta venues are newer and have seen less real-world use.</sub>

<details>
<summary>Exactly which accounts and products</summary>

- **OKX**; **Binance** Portfolio Margin and USDⓈ-M futures; **Bybit** unified accounts; **Gate** USDT futures;
  **Hyperliquid** (wallet address only, no key).
- **Bitget** USDT-M futures, classic and unified accounts.
- **Deribit** BTC/ETH perpetuals and futures, inverse and USDC-settled; options positions show in Live, read-only.
- **Coinbase** Advanced Trade: US futures (perpetual-style included) and USD spot fills.
- **Kraken Futures**: perpetual and fixed-maturity. Live updates from 1 March 2027 need a second, kraken.com key ([why](docs/kraken-websocket.md)).
- **tastytrade** (US broker, Beta): stocks and ETFs: positions, stops, orders and trades. Options and futures are
  not read yet. [Setup](docs/tastytrade.md).

Binance and Bybit refuse servers in the US.

</details>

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

### What it does

| | |
| --- | --- |
| **Live monitor** | Positions, stops and orders once a minute, and within seconds of a fill, a stop change or a liquidation risk on the exchange's private stream. |
| **Rules** | Per-trade loss limit, total risk limit, daily loss limit, longest hold, most positions in one direction, pause after a win, required stop, no adding to losers. Each can be switched off. |
| **Custom rules** | Your own rules in JavaScript, by hand or with any AI from [the specification](docs/custom-rules.md). Test a rule on past trades before turning it on; rules run in a sandbox and can only read and alert. |
| **Alerts** | Telegram, Discord, email (SMTP), Resend, WeCom group robot, ServerChan, PushPlus and Web Push to browsers and phones, in English or Chinese. A self-test sends a `[TEST]` trade through the whole pipeline. |
| **History dashboard** | Closed trades synced every hour with real fees and funding: cumulative and monthly result, largest losses, holding time, long vs short, instruments, costs, a sortable trade list, and what breaking each rule cost. |
| **Journal and trial** | Notes, tags and a plan (with its stop) per trade; trial periods that score a stretch of trading on execution and results before you size up. |
| **Daily report** | At a time you choose: the day's realized result, closed trades and the rules they broke, positions without a full stop, the day's alerts. |
| **Import and export** | CSV and XLSX import (exchange layouts or any file with a column mapping), CSV/XLSX export of trades and fills, a yearly summary per coin and a printable yearly review. [Details](docs/import-export.md). |
| **Phone app** | Installs as a PWA with bottom tabs; opens offline with the last Live, Dashboard and Trades data, read-only. [More](#install-on-a-phone). |
| **Encrypted backups** | Daily snapshots compressed and encrypted with [age](https://age-encryption.org) to your public key, kept locally, in a private GitHub repository or pulled over ssh, with a verified restore. [Details](docs/deploy.md#encrypted-backups). |
| **AI, opt-in** | Ask your history, trade review, tailor rules, daily report note, weekly review, advice after an alert, "been here before" (similar past trades) and a state-of-mind check-in (optionally with sleep and HRV from an iPhone Shortcut). [How it is evaluated](docs/ai-eval.md). |
| **MCP server** | Lets outside agents read your trading history; off until you create an access token. |
| **Plugin kernel** | Everything around a small kernel is a plugin you can turn on and off without a restart. Third-party plugins are sandboxed WebAssembly with signed packages; the public marketplace is **coming soon**. [Write one](#writing-a-plugin). |

## Quick start

Pick a server in a region your exchanges serve: **Binance answers HTTP 451 to US addresses.**

### Railway

[![Deploy on Railway](https://railway.com/button.svg)](https://railway.com/new/template/gHUcG5?utm_medium=integration&utm_source=button&utm_campaign=sealpilot)

The template builds the image and sets up a volume for the database, a generated `SEALPILOT_MASTER_KEY` and HTTPS on
a `*.up.railway.app` domain. If you use Binance, set the region to **EU West** or **Southeast Asia** before the
first deploy. When it is up, find `setup token` in **Deploy Logs**, open the domain and choose the admin password.
Master key, backups, static IPs and updates: [docs/railway.md](docs/railway.md).

### Docker

```bash
git clone https://github.com/beyond009/sealpilot.git && cd sealpilot
docker compose up -d --build
docker compose logs sealpilot | grep "setup token"
```

Open `http://127.0.0.1:8080`, enter the setup token and choose the admin password. Each release also publishes a
prebuilt image for amd64 and arm64 at `ghcr.io/beyond009/sealpilot`.

- The UI listens on `127.0.0.1` only. **No domain is needed**: use an ssh tunnel
  (`ssh -L 8080:127.0.0.1:8080 your-server`) or Tailscale, or a reverse proxy with HTTPS on your own domain.
  The phone app needs HTTPS. All the options: [docs/deploy.md](docs/deploy.md#reaching-the-ui-do-you-need-a-domain).
- `data/` holds the database; `secrets/master.key` encrypts the stored API keys and channel tokens.
  **Back up both, separately.**
- Time zone, the container user and running commands inside it: [docs/deploy.md](docs/deploy.md#docker).

### Binary and systemd

Each release has Linux binaries for x86_64 and aarch64 (ARM servers such as Graviton or Ampere) with checksums;
pick the one matching `uname -m`:

```bash
asset=sealpilot-linux-$(uname -m)   # sealpilot-linux-x86_64 or sealpilot-linux-aarch64
base=https://github.com/beyond009/sealpilot/releases/latest/download
curl -fLO "$base/$asset" -fLO "$base/$asset.sha256" && sha256sum -c "$asset.sha256"
```

[docs/deploy.md](docs/deploy.md) installs it under systemd with its own user, then gives you one-command upgrades
(the deploy script picks the right binary for the server) with automatic rollback, encrypted backups and an outside
heartbeat.

<details>
<summary>From source</summary>

Needs Rust (stable) and Node.js 22 or later.

```bash
git clone https://github.com/beyond009/sealpilot.git && cd sealpilot
(cd web && npm ci && npm run build)     # the server embeds web/dist
cargo run --release -p sealpilot        # listens on 127.0.0.1:8080; prints the setup token
```

The database goes to `./data` and the master key to `./secrets/master.key` unless configured otherwise.

</details>

> [!IMPORTANT]
> - **Back up the master key** (`secrets/master.key`, or `SEALPILOT_MASTER_KEY`) somewhere other than the server,
>   once. Without it the stored API keys and channel tokens cannot be read, even from a backup.
> - **Use read-only keys** and bind them to the server's IP where the exchange allows it. SealPilot refuses keys that
>   can trade or withdraw anyway, but a key that cannot is safer wherever it ends up.

### First steps

1. **Add an exchange account** with a key that has **read permission only** (steps per exchange below).
2. **Set your rules**, the time zone of your trading day and the alert language.
3. **Add an alert channel** and send a test message.
4. Optionally, **add a model provider** under AI to turn on the AI features.

<details>
<summary>Creating a read-only key</summary>

- OKX: API → Create API key → permission "Read" only → IP allowlist.
- Binance: API Management → Create API → only "Enable Reading" → restrict access to trusted IPs.
- Bitget: API Management → Create API key → System-generated → set a passphrase → permissions "Read-only" →
  bind the server's IP. Classic and unified accounts both work.
- Deribit: Account → API → Add new key (Deribit-generated) → scopes Account "Read" and Trade "Read", nothing
  "Read + Write" → IP whitelist: the server's IP. Enter the Client ID and Client Secret.
- tastytrade: an OAuth application with only the "read" scope and a personal grant; enter the account number, the
  client secret and the refresh token. [Step by step](docs/tastytrade.md).

</details>

### Install on a phone

SealPilot installs as an app (PWA). On iPhone or iPad: Safari → Share → Add to Home Screen. On Android, Chrome,
Edge and desktop: the browser's install prompt, or **Install app** in the app (the sidebar, or More in the installed
app), which also shows the steps for each platform. The installed app has bottom tabs (Live, Trades, AI, More),
opens with no network and then shows the last Live, Dashboard and Trades data kept on the device, marked
"offline, data from HH:MM" and read-only (kept up to 3 days, removed on sign-out; sign-in, keys, push devices and
channels are never cached). A new build is offered as "new version available". Web Push needs the page served over
HTTPS (or opened on localhost); notifications on iPhone need iOS 16.4 or later and the home-screen app.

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

### Command line

The same binary has a few subcommands. They read the same environment as the server, so run them with the service's
variables (in Docker: `docker compose exec -u sealpilot sealpilot sealpilot …`).

| Command | |
| --- | --- |
| `sealpilot` | Run the server. |
| `sealpilot add-account <exchange> <label>` | Add an account with the key piped in on stdin, so it never appears in the command line or history. Runs the same read-only check and first sync as the web form. |
| `sealpilot backup` | Take an encrypted backup now ([details](docs/deploy.md#encrypted-backups)). |
| `sealpilot restore --from <file> --identity <key>` | Check (`--verify-only`) or restore a backup ([details](docs/deploy.md#restore)). |

```bash
printf 'KEY=...\nSECRET=...\nPASSPHRASE=...\n' | sealpilot add-account okx "OKX"
```

## Security and privacy

- **Read-only.** Exchange clients implement read endpoints only. Keys with trade, transfer or withdrawal permission
  are refused when added, and every stored key is checked again on start and every 24 hours. There is no
  order-placing API in the kernel and no permission that could grant one.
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

## How it works

```mermaid
flowchart LR
  ex["Exchanges<br/>read-only keys"] -->|"REST + private streams"| sp["<b>sealpilot</b> on your server<br/>one Rust binary + one SQLite file"]
  sp -->|"alerts, daily report"| ch["Alert channels<br/>Telegram · Discord · email · WeCom · Web Push · …"]
  sp <-->|"web UI, phone app"| you["You"]
  sp -.->|"opt-in · labels replaced · no keys"| llm["Your model provider"]
```

Inside the binary, a small kernel owns identity, sealed secrets, storage, the trade data, events, permissions and
audit; everything else is a plugin.

```mermaid
flowchart LR
  subgraph app["sealpilot (one process)"]
    direction LR
    kernel["Kernel<br/>identity · vault · storage<br/>trade data · events<br/>permissions · audit · LLM gateway"]
    builtin["Built-in plugins<br/>(Rust, linked in)<br/>exchange.* · rules.* · notify.*<br/>llm.* · ai.* · journal.* · mcp"]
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

- **Kernel**: a plugin gets a `Ctx`; everything it registers (routes, timers, listeners, services, UI slots) is an
  effect undone when it stops.
- **Three kinds of plugin, one permission model**: built-in Rust (official, in this repo), WASM components (anyone,
  sandboxed) and external processes (developer mode only, not sandboxed).
- **Manifest** (`plugin.toml`): id, version, kind, permissions such as `read:trades`, `net:api.example.com`,
  `llm:use`, `ui:dashboard.card`, events listened to and emitted, services provided.
- **Browser part**: `definePlugin({ apply(ctx) { ctx.slots.register(...) } })` with
  [`@sealpilot/plugin-client`](web/packages/plugin-client/README.md).

The full design is [RFC 0001](docs/rfc/0001-plugins.md).

### Writing a plugin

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

### Marketplace

**Coming soon.** The pipeline is built: a public marketplace repository where a plugin is listed by a pull request
pinned to a commit, rebuilt reproducibly by CI, checked (WASM imports, `cargo-deny`, a hostile-behaviour suite, a
privacy probe, a permission diff), reviewed by people and signed. SealPilot fetches the index only when you open the
Market tab. The marketplace repository and its signing key exist but are not public yet, so a real install's Market
tab says so; the demo shows a sample index. The template and the review rules are in [market/](market/README.md).

## Roadmap

Following the phases in [RFC 0001](docs/rfc/0001-plugins.md#13-phases-and-acceptance):

- [x] Kernel, effects, services, events, storage namespaces, audit
- [x] Model providers, AI features, MCP, health and the journal (notes, tags, plans) as built-in plugins
- [x] Rules engines (`rules.core`, `rules.custom`) and notification channels (`notify.*`) as built-in plugins
- [x] Exchanges, history sync, import, export and trial as built-in plugins
- [x] WASM host, guest SDK, `sp-plugin`, signed `.spx` packages, process plugins, browser sandbox
- [x] Re-check stored keys for read-only permissions on start and every 24 hours
- [ ] Live monitor and alert delivery running through the rules and notification plugins
- [ ] Public marketplace repository, signing key and index
- [ ] More exchanges and more AI tools as WASM plugins

## Documentation

| Guide | |
| --- | --- |
| [Self-hosting](docs/deploy.md) | systemd, Docker, reaching the UI, upgrades and rollback, encrypted backups and restore, heartbeat |
| [Railway](docs/railway.md) | the template, master key, static IPs, backups, updates |
| [Custom rules](docs/custom-rules.md) | the JavaScript rule specification (also for asking an AI to write one) |
| [Import and export](docs/import-export.md) | supported files, column mapping, export formats, yearly review |
| [Writing plugins](docs/plugins/getting-started.md) | SDK, `sp-plugin`, permissions, iframe UI, signing; [process protocol](docs/plugins/process-protocol.md) |
| [AI eval](docs/ai-eval.md) | how the AI features are tested and graded, with results |
| [Testing](docs/testing.md) | unit, golden and browser end-to-end tests |
| [Licensing](docs/licensing.md) | which licence covers which directory |
| [RFC 0001](docs/rfc/0001-plugins.md) | the plugin architecture |
| [Brand](docs/brand/README.md) | logo and colours |

## Contributing

Issues and pull requests are welcome; read [CONTRIBUTING.md](CONTRIBUTING.md) first. Every commit carries a
[DCO](https://developercertificate.org/) sign-off (`git commit -s`); there is no CLA. User-facing text exists in
English and Chinese, so changes update both. Please follow the [Code of Conduct](CODE_OF_CONDUCT.md); changes are
listed in [CHANGELOG.md](CHANGELOG.md).

Plugins belong in their own repositories (and, once it opens, the marketplace), not here: start with
[docs/plugins/getting-started.md](docs/plugins/getting-started.md), the [examples](plugins-examples/) and the
marketplace's [CONTRIBUTING](market/CONTRIBUTING.md).

## License

SealPilot is free software with two licences:

| Part | Licence |
| --- | --- |
| **The app**: the server, the kernel, the built-in plugins and the web app | [GNU Affero General Public License v3.0](LICENSE) (`AGPL-3.0-only`) |
| **The plugin SDK**: `sp-plugin`, the guest SDK `crates/plugin-guest`, the WIT package `wit/`, `@sealpilot/plugin-client`, `@sealpilot/ui`, the examples in `plugins-examples/` and the marketplace template in `market/` | [Apache License 2.0](LICENSE-APACHE) |

- **The app**: use it, change it and run it for yourself freely. If you **offer SealPilot to other people as a
  network service**, a modified version included, you must offer those users the corresponding source of what you
  run. The app links to its source on the sign-in page; if you run a modified version, point `SEALPILOT_SOURCE_URL`
  at your source.
- **The plugin SDK**: plugins that talk to the kernel only through the WIT/SDK interface are not derivative works of
  the core under this split: **plugin authors choose their own licence.**

Details, and which licence each directory has: [docs/licensing.md](docs/licensing.md). Fonts, logos, trademarks and
dependencies: [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## Acknowledgements

SealPilot stands on [Rust](https://www.rust-lang.org), [Tokio](https://tokio.rs), [axum](https://github.com/tokio-rs/axum),
[SQLx](https://github.com/launchbadge/sqlx) and [SQLite](https://sqlite.org), [Wasmtime](https://wasmtime.dev),
[age](https://age-encryption.org), [React](https://react.dev) and [Vite](https://vite.dev), and the
[Archivo](https://github.com/Omnibus-Type/Archivo) typeface. Thank you to everyone who builds them; the full list is
in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

**Trademarks.** The SealPilot name and mark belong to the SealPilot project. Exchange names and logos belong to their
owners and are used only to identify the venues SealPilot supports; SealPilot is not affiliated with or endorsed by
any of them.
