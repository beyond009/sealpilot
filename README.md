<div align="center">

# SealPilot

**A self-hosted trading co-pilot.**
Your whole trading history as a dashboard, live alerts when you break your own rules, and a daily report,
on your own server, with read-only keys that never leave it.

English · [简体中文](README.zh-CN.md)

[![Deploy on Railway](https://railway.com/button.svg)](https://railway.com/new/template/gHUcG5?utm_medium=integration&utm_source=button&utm_campaign=sealpilot)
&nbsp;
[![CI](https://github.com/beyond009/sealpilot/actions/workflows/ci.yml/badge.svg)](https://github.com/beyond009/sealpilot/actions/workflows/ci.yml)
&nbsp;
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

---

## Contents

- [What it does](#what-it-does)
- [Deploy](#deploy): [Railway (one click)](#railway-one-click) · [Docker on your own server](#docker-on-your-own-server)
- [First steps](#first-steps)
- [Configuration](#configuration)
- [Security](#security)
- [Develop](#develop)

## What it does

| | |
| --- | --- |
| **Accounts** | OKX, Binance Portfolio Margin, Binance USDⓈ-M futures, Bybit unified accounts, Gate USDT futures, Hyperliquid (wallet address only, no key). Keys that can trade or withdraw are refused. Binance and Bybit refuse servers in the US. |
| **History dashboard** | Closed trades are synced every hour: cumulative and monthly result, largest losses, holding time, long vs short, instruments, costs, and a sortable trade list. Every trade is checked against your rules, so you see what breaking each one cost. |
| **Rules** | Per-trade loss limit, total risk limit, daily loss limit, longest hold, most positions in one direction, pause after a win, required stop, no adding to losers. Each can be switched off. |
| **Custom rules** | Write your own rules in JavaScript, by hand or with any AI: give it [the specification](docs/custom-rules.md) and describe the rule. Test a rule on your past trades before turning it on. Rules run in a sandbox and can only read and alert. |
| **Live monitor** | Positions, stops and orders are read once a minute, and at once when the exchange's private stream reports an order, a stop change or a liquidation risk. |
| **Alerts** | Telegram, Discord, email (Resend or any SMTP server), WeChat (WeCom group robot, ServerChan, PushPlus), and Web Push to a browser or phone. |
| **Daily report** | At a time you choose: the day's realized result, closed trades and the rules they broke, positions without a full stop, the day's alerts. |

> **Status: early development.** Everything above works; expect rough edges. See [DESIGN.md](DESIGN.md).

<details>
<summary>How far back the history goes</summary>

- OKX keeps all closed positions; fill details (adds, maker/taker) go back three months.
- Binance's API keeps about six months of fills. For older years use **Download full history** (Binance prepares a
  file per year and allows only a few such requests a month; SealPilot asks once per year and never retries) or
  **Import files** with history files you exported from the website.

</details>

## Deploy

Pick a server in a region your exchanges serve: **Binance answers HTTP 451 to US addresses.**

### Railway (one click)

1. Click **Deploy on Railway** above. The template builds the Docker image and sets up:
   - a volume at `/app/data` for the database,
   - a generated `SEALPILOT_MASTER_KEY` variable that encrypts your stored keys,
   - HTTPS on a `*.up.railway.app` domain.
2. Before the first deploy, set the service's region to **EU West (Amsterdam)** or **Southeast Asia (Singapore)**
   if you use Binance (Settings → Deploy → Regions).
3. When the deploy is up, open **Deploy Logs**, find the line with `setup token`, open the service's domain and
   enter the token to choose the admin password.

**Back up `SEALPILOT_MASTER_KEY`** (Variables tab) somewhere safe. Without it, the stored API keys and channel tokens
cannot be read, even with the database.

Railway's outbound address can change between deploys, so an exchange key bound to one IP may stop working. Bind keys
only if your Railway plan gives the service a static outbound IP; otherwise leave the IP list empty (the key stays
read-only either way).

### Docker on your own server

```bash
git clone https://github.com/beyond009/sealpilot.git && cd sealpilot
docker compose up -d --build
docker compose logs sealpilot | grep "setup token"
```

Open `http://127.0.0.1:8080`, enter the setup token from the log and choose the admin password.

- The UI listens on `127.0.0.1` only. To reach it from elsewhere, put a reverse proxy with HTTPS in front (Caddy,
  nginx), or tunnel: `ssh -L 8080:127.0.0.1:8080 your-server`. Set `SEALPILOT_SECURE_COOKIE=true` behind HTTPS.
- `data/` holds the database; `secrets/master.key` encrypts the stored API keys and channel tokens.
  **Back up both, separately.**

## First steps

1. **Add an exchange account** with a key that has **read permission only**:
   - OKX: API → Create API key → permission "Read" only → IP allowlist.
   - Binance: API Management → Create API → only "Enable Reading" → restrict access to trusted IPs.
2. **Set your rules**, the time zone of your trading day and the alert language.
3. **Add an alert channel** and send a test message.

A key can also be piped in from the server's shell, so it never appears in the command line or history. It runs the
same read-only check and first sync as the web form; use the same environment as the service:

```bash
printf 'KEY=...\nSECRET=...\nPASSPHRASE=...\n' | sealpilot add-account okx "OKX"
```

Web Push needs the page served over HTTPS (or opened on localhost); on iPhone, add it to the home screen first.

## Configuration

| Variable | Default | |
| --- | --- | --- |
| `SEALPILOT_BIND` | `127.0.0.1:8080` | Address to listen on (`0.0.0.0:8080` in the Docker image). |
| `SEALPILOT_DATA_DIR` | `data` | Folder of the SQLite database (`/app/data` in the Docker image). |
| `SEALPILOT_MASTER_KEY` | — | The master key itself: base64 of 32 bytes, or 64 hex digits. Takes precedence over the file. |
| `SEALPILOT_MASTER_KEY_FILE` | `secrets/master.key` | Used when `SEALPILOT_MASTER_KEY` is unset; created on first start (mode 600). |
| `SEALPILOT_SECURE_COOKIE` | `false` | Set `true` when served over HTTPS. |

## Security

- **Read-only by design**: the exchange clients implement read endpoints only, and keys with trade, transfer or
  withdrawal permission are refused when added.
- Stored secrets are sealed with AES-256-GCM, bound to their row.
- One admin account, argon2 password hash, HttpOnly SameSite=Strict session cookie, failed-login limit,
  strict Content-Security-Policy, **no telemetry**.

Report security issues privately through the repository's security advisories.

## Develop

```bash
cd web && npm ci && npm run build && cd ..   # the server embeds web/dist
cargo test && cargo run -p sealpilot
cd web && npm run dev                        # UI with hot reload, proxies /api to :8080
```

`scripts/check-leaks.sh` is a pre-commit check against committing secrets. Install it with
`ln -s ../../scripts/check-leaks.sh .git/hooks/pre-commit`; set `SEALPILOT_DENYLIST` to a file of your own words
that must never be committed (keep that file outside the repository).

## License

[MIT](LICENSE)
