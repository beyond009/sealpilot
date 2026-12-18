# SealPilot

A self-hosted trading co-pilot. Connect your exchange accounts with **read-only** API keys and get a dashboard of
your whole trading history, live rule alerts (no stop, adding to a loser, too many positions, daily loss limit, …)
and a daily report — on your own server, with your keys never leaving it.

> **Status: early development.** Milestone 1 (accounts, rules, alert channels, login) works.
> History sync, the dashboard and the live monitor are next. See [DESIGN.md](DESIGN.md).

[中文说明](#中文说明)

## What it does

- **Accounts**: OKX, Binance Portfolio Margin, Binance USDⓈ-M futures. Keys that can trade or withdraw are refused.
- **History and dashboard**: closed trades are synced every hour and shown as a dashboard (cumulative result, monthly
  result, largest losses, holding time, long vs short, instruments, costs) and a sortable trade list. Every trade is
  checked against your rules, so you see what breaking each rule cost.
  - OKX keeps all closed positions; fill details (adds, maker/taker) go back three months.
  - Binance's API keeps about six months of fills. For older years use **Download full history** (Binance prepares a
    file per year and allows only a few such requests a month; SealPilot asks once per year and never retries) or
    **Import files** with history files you already exported from the website.
- **Rules**: per-trade loss limit, total risk limit, daily loss limit, longest hold, most positions in one direction,
  pause after a win, required stop, no adding to losers. Each one can be switched off.
- **Live monitor**: open positions, stops and orders are read once a minute, and at once when the exchange's private
  stream reports an order, a stop change or a liquidation risk. The Live page shows each position's stop coverage and
  loss at the stop, today's realized result against the daily limit, open orders and recent alerts.
- **Alerts**: Telegram, Discord, email (Resend or any SMTP server), WeChat (via a WeCom group robot, ServerChan or PushPlus), and
  notifications straight to a browser or phone (Web Push; the page must be served over HTTPS or opened on
  localhost, and on iPhone added to the home screen first).
- **Daily report**: at a time you choose, the day's realized result, closed trades and the rules they broke, open
  positions without a full stop, and the alerts of the day.

## Run it

Requirements: Docker, and a server in a region your exchanges serve (Binance answers HTTP 451 to US addresses).

```bash
git clone <this repository> sealpilot && cd sealpilot
docker compose up -d --build
docker compose logs sealpilot | grep "setup token"
```

Open `http://127.0.0.1:8080` (through an SSH tunnel or your reverse proxy), enter the setup token from the log and
choose the admin password.

- The UI listens on `127.0.0.1` only. To reach it from elsewhere, put a reverse proxy with HTTPS in front
  (or use `ssh -L 8080:127.0.0.1:8080 your-server`), and set `SEALPILOT_SECURE_COOKIE=true` behind HTTPS.
- `data/` holds the database; `secrets/master.key` encrypts the stored API keys and channel tokens.
  **Back up both, separately.** Without the master key, stored keys cannot be read.

### Exchange keys

Create a key with **read permission only** and bind it to your server's IP:

- OKX: API → Create API key → permission "Read" only → IP allowlist.
- Binance: API Management → Create API → only "Enable Reading" → restrict access to trusted IPs.

### Adding a key from the server's shell

Instead of the web form, a key can be piped in on the server (it never appears in the command line or history):

```bash
printf 'KEY=...\nSECRET=...\nPASSPHRASE=...\n' | sealpilot add-account okx "OKX"
```

It runs the same read-only check as the web form and the first sync. Use the same environment as the service.

### Configuration

| Variable | Default | |
| --- | --- | --- |
| `SEALPILOT_BIND` | `127.0.0.1:8080` | Address to listen on (`0.0.0.0:8080` inside Docker). |
| `SEALPILOT_DATA_DIR` | `data` | Folder of the SQLite database. |
| `SEALPILOT_MASTER_KEY_FILE` | `secrets/master.key` | Created on first start (mode 600). |
| `SEALPILOT_MASTER_KEY` | — | Alternative: the key itself, base64 of 32 bytes. |
| `SEALPILOT_SECURE_COOKIE` | `false` | Set `true` when served over HTTPS. |

## Develop

```bash
cd web && npm ci && npm run build && cd ..   # the server embeds web/dist
cargo test && cargo run -p sealpilot
cd web && npm run dev                        # UI with hot reload, proxies /api to :8080
```

`scripts/check-leaks.sh` is a pre-commit check against committing secrets. Install it with
`ln -s ../../scripts/check-leaks.sh .git/hooks/pre-commit`; set `SEALPILOT_DENYLIST` to a file of your own words
that must never be committed (keep that file outside the repository).

## Security

- Read-only by design: the exchange clients implement read endpoints only, and keys with trade, transfer or
  withdrawal permission are refused when added.
- Stored secrets are sealed with AES-256-GCM, bound to their row.
- One admin account, argon2 password hash, HttpOnly SameSite=Strict session cookie, failed-login limit,
  strict Content-Security-Policy, no telemetry.

Report security issues privately through the repository's security advisories.

## License

MIT

---

## 中文说明

SealPilot 是一个自己部署的交易副驾驶：用**只读** API Key 连上你的交易所账户，它会在你自己的服务器上：

- 把全部交易历史做成面板：资金曲线、月度盈亏、最大亏损、持仓时长、违反规则的代价；
- 实时检查你的规则，违规时推送提醒：没挂止损、浮亏加仓、同方向仓位过多、到达单日亏损上限等；
- 每天发一份日报。

Key 只保存在你自己的服务器上，加密存放；能交易或提币的 Key 会被直接拒绝。

**部署**：准备一台交易所支持地区的服务器（币安不对美国 IP 提供服务），装好 Docker，然后：

```bash
docker compose up -d --build
docker compose logs sealpilot | grep "setup token"
```

用日志里的初始化口令打开 `http://127.0.0.1:8080`（通过 SSH 隧道或反向代理），设置管理员密码，然后：

1. 添加交易所账户：只勾"读取"权限，并在交易所绑定服务器 IP；
2. 设置规则；
3. 添加提醒渠道：Telegram、Discord，或通过企业微信群机器人、Server酱、PushPlus 推送到微信。

请分别备份 `data/`（数据库）和 `secrets/master.key`（主密钥）。丢了主密钥，保存的 Key 就读不出来了。

**历史数据**：OKX 能拿到全部已平仓位（加仓、吃单等细节只有最近三个月）。币安接口只保留约半年的成交，更早的用账户里的"下载完整历史"（币安按年生成文件，每月只允许申请几次，SealPilot 每年只申请一次、失败不重试），或者"导入文件"上传你从网页导出的历史文件。

**实时监控**：每分钟读取一次持仓、止损和挂单；交易所私有推送一有成交、止损变化或强平风险就立刻再查。"实时"页显示每个仓位的止损覆盖和止损处亏损、今日已实现对比单日上限、挂单和最近的提醒。在"规则"页设置交易日所在时区、提醒语言，以及是否推送每笔挂单和成交。

**提醒渠道**：Telegram、Discord、邮件（Resend 或任意 SMTP 服务器）、微信（企业微信群机器人、Server酱、PushPlus），以及直接弹到浏览器或手机的通知（Web Push：页面要通过 HTTPS 或 localhost 打开，iPhone 要先添加到主屏幕）。

**每日日报**：在你设定的时间发送当天已实现盈亏、平仓交易和违反的规则、止损没覆盖全部仓位的持仓，以及当天的提醒。

**当前进度**：账户、规则、提醒渠道（含邮件和浏览器推送）、历史面板、实时监控和每日日报都已完成。
