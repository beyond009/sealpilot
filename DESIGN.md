# SealPilot design

SealPilot is a self-hosted trading co-pilot. You run it on your own server, connect your exchange accounts with
**read-only** API keys, and it gives you:

1. **A dashboard built from your full history**: equity curve, monthly results, biggest losses, holding time,
   fees and funding, per-instrument results, and how much your own rules would have saved you.
2. **Live monitoring with alerts**: rule checks on every order and position (no stop, adding to a loser,
   too many positions in one direction, daily loss limit, …), pushed to Telegram, Discord, email, browser push or WeChat.
3. **A daily report** and a per-trade review page.

It never places, changes or cancels orders, and it refuses keys that can trade or withdraw.

## Principles

- **Your keys stay on your server.** No telemetry, no phone-home, no third party sees keys or trades
  (except the notification services you configure, which receive only the alert text).
- **One binary, one file.** A single Rust executable serves the API and the web UI; all state is one SQLite file.
  `docker compose up` is the whole install. Backup = copy `data/`.
- **Read-only by construction.** Keys are checked for read-only permissions when added and on every start;
  exchange clients only implement read endpoints.
- **Rules you choose.** Every rule can be switched off and every threshold changed; nothing is on by surprise.

## Architecture

```
            ┌───────────────── sealpilot (one process) ─────────────────┐
 browser ──►│ axum HTTP: /api/*  +  embedded web UI (React build)        │
            │                                                            │
            │ accounts ─► exchange clients (REST, signed, read-only)     │
            │               │            └─► history sync ─► trades      │
            │               └─► private WebSocket streams ─► events      │
            │ monitor: reconcile every N s + on each event ─► rules      │
            │ rules ─► alerts ─► notifier (telegram, discord, email,     │
            │                      web push, wecom, serverchan, pushplus)│
            │ scheduler: daily report                                    │
            │ SQLite (sqlx, WAL)                                         │
            └────────────────────────────────────────────────────────────┘
```

### Crates

| Crate | Role |
| --- | --- |
| `sealpilot-core` | Domain types (fills, positions, round trips, stats), rule engine, report text. Pure, no I/O, unit tested. |
| `sealpilot-exchange` | Read-only clients: OKX v5, Binance Portfolio Margin (papi), Binance USDⓈ-M (fapi). REST + private streams, normalized into core types. |
| `sealpilot-notify` | Notification channels behind one trait. |
| `sealpilot` (bin) | Config, SQLite store, key encryption, auth, HTTP API, monitor loop, scheduler, embedded web UI. |

`web/` holds the React + Vite UI, built into `web/dist` and embedded in the binary.

### Data (SQLite)

- `settings` – key/value (rule thresholds, timezone, report time).
- `users` – one admin account (argon2 password hash); sessions in `sessions`.
- `accounts` – exchange, label, encrypted key material, status, last sync.
- `fills` – every fill from history sync and streams; unique per (account, exchange trade id).
- `income` – funding, fees, liquidation fees, transfers.
- `trips` – round trips rebuilt from fills (open → flat), with result, fees, funding, hold time, rule tags.
- `orders_events` – live order events (new / filled / cancelled / liquidation).
- `positions_live` – the monitor's view of open positions (first seen, max size, last uPnL).
- `alerts` – every alert raised and where it was sent.
- `channels` – notification channel configs (secrets encrypted).

### Key storage

API secrets, passphrases and channel tokens are encrypted with AES-256-GCM. The data key comes from
`SEALPILOT_MASTER_KEY` (env or a file outside `data/`). A stolen database file alone does not reveal keys.
Users are told to bind each key to the server's IP on the exchange side.

### Rules (first set)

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

The same rule engine runs on history ("what breaking each rule cost you") and live.

### Exchanges (first set)

- OKX: swaps and futures (positions-history for full trade results, fills, bills archives for older years).
- Binance Portfolio Margin: UM fills via the async download (years of history), income, conditional/algo orders, user stream.
- Binance classic USDⓈ-M futures (fapi): same as above for non-PM accounts.

Notes learned the hard way:
- OKX blocks requests without a User-Agent (Cloudflare 1010); WebSocket port 8443 is being retired (use 443);
  algo-order channels live on `/ws/v5/business`.
- Binance returns HTTP 451 to US IPs. PM conditional-order endpoints return 404 since 2026-04; use
  `/papi/v1/um/algo/openAlgoOrders`. Async downloads are rate-limited per month: request once, never retry blindly.

### Notifications

Telegram bot, Discord webhook, email (SMTP), browser push (Web Push / VAPID; on phones, after adding the page to the home screen),
and WeChat through a WeCom (企业微信) group robot webhook, ServerChan (Server酱) or PushPlus.
Personal WeChat has no official bot API, so these relays are the supported routes.

### Web UI

- First run: create the admin password, then a setup wizard (add account → test key → choose rules → add a channel → send a test).
- Dashboard: KPI tiles, equity curve, monthly bars, biggest losses, hold-time and instrument breakdowns, rule cost table.
- Trades: filterable list; each trade shows its fills, chart, rule tags and a note.
- Live: open positions with stop coverage and risk, open orders, today's result.
- Alerts: history and rule settings. Channels: add, test, enable per rule.

### Security

- Binds to `127.0.0.1` by default; expose it through your own reverse proxy with HTTPS, or a tunnel.
- Session cookie: HttpOnly, SameSite=Strict, Secure behind HTTPS. Login rate limit.
- No secrets in logs; API responses never return stored secrets (only "set / not set").

## Milestones

1. **Skeleton**: workspace, config, SQLite migrations, key encryption, admin login, health, Docker, CI, leak guard.
2. **History + dashboard**: OKX and Binance sync, round trips, stats, dashboard and trades pages.
3. **Live monitor + alerts**: streams, reconcile loop, rule engine, Telegram / Discord / email / WeCom / ServerChan / PushPlus.
4. **Browser push, daily report, trade review notes.**
5. **Docs and first release** (images on a registry, upgrade notes).
