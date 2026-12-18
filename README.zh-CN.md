<div align="center">

# SealPilot

**自己部署的交易副驾驶。**
把全部交易历史做成面板，违反自己的规则时实时提醒，每天一份日报。
跑在你自己的服务器上，只读 Key 不出服务器。

[English](README.md) · 简体中文

[![Deploy on Railway](https://railway.com/button.svg)](https://railway.com/new/template/gHUcG5?utm_medium=integration&utm_source=button&utm_campaign=sealpilot)
&nbsp;
[![CI](https://github.com/beyond009/sealpilot/actions/workflows/ci.yml/badge.svg)](https://github.com/beyond009/sealpilot/actions/workflows/ci.yml)
&nbsp;
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

---

## 目录

- [功能](#功能)
- [部署](#部署)：[Railway 一键部署](#railway-一键部署) · [自己的服务器（Docker）](#自己的服务器docker)
- [开始使用](#开始使用)
- [配置](#配置)
- [安全](#安全)
- [开发](#开发)

## 功能

| | |
| --- | --- |
| **账户** | OKX、币安统一账户、币安 U 本位合约、Bybit 统一账户、Gate U 本位合约、Hyperliquid（只要钱包地址，不要 Key）。能交易或提币的 Key 会被直接拒绝。币安和 Bybit 拒绝美国的服务器。 |
| **历史面板** | 每小时同步已平仓位：资金曲线、月度盈亏、最大亏损、持仓时长、多空对比、品种、成本，以及可排序的交易列表。每笔交易都对照你的规则检查，能看到违反每条规则的代价。 |
| **规则** | 单笔亏损上限、总风险上限、单日亏损上限、最长持仓时间、同方向最多仓位、盈利后暂停、必须挂止损、不许浮亏加仓。每条都可以单独关闭。 |
| **自定义规则** | 用 JavaScript 写自己的规则，可以手写，也可以交给任意 AI：把[规则说明](docs/custom-rules.md)发给它，再描述你想要的规则。启用前先用你过去的交易测试。规则在沙箱里运行，只能读数据和发提醒。 |
| **实时监控** | 每分钟读取一次持仓、止损和挂单；交易所私有推送一有成交、止损变化或强平风险就立刻再查。 |
| **提醒** | Telegram、Discord、邮件（Resend 或任意 SMTP）、微信（企业微信群机器人、Server酱、PushPlus），以及直接弹到浏览器或手机的通知（Web Push）。 |
| **每日日报** | 在你设定的时间发送：当天已实现盈亏、平仓交易和违反的规则、止损没覆盖全部仓位的持仓、当天的提醒。 |

> **当前状态：早期开发。** 以上功能都已可用，细节还在打磨。设计说明见 [DESIGN.md](DESIGN.md)（英文）。

<details>
<summary>历史数据能拿到多久</summary>

- OKX 能拿到全部已平仓位；加仓、吃单/挂单等成交细节只有最近三个月。
- 币安接口只保留约半年的成交。更早的用账户里的 **下载完整历史**（币安按年生成文件，每月只允许申请几次，SealPilot
  每年只申请一次、失败不重试），或者 **导入文件**，上传你从网页导出的历史文件。

</details>

## 部署

服务器要放在交易所支持的地区：**币安对美国 IP 返回 HTTP 451。**

### Railway 一键部署

1. 点上面的 **Deploy on Railway**。模板会构建 Docker 镜像，并自动配置：
   - 挂在 `/app/data` 的存储卷，放数据库；
   - 自动生成的 `SEALPILOT_MASTER_KEY` 变量，用来加密保存的 Key；
   - `*.up.railway.app` 域名和 HTTPS。
2. 如果要连币安，首次部署前把服务的区域改成 **EU West（阿姆斯特丹）** 或 **Southeast Asia（新加坡）**
   （Settings → Deploy → Regions）。
3. 部署完成后打开 **Deploy Logs**，找到含 `setup token` 的那一行，打开服务的域名，输入这个初始化口令并设置管理员密码。

**把 `SEALPILOT_MASTER_KEY`（Variables 页）另外备份好。** 丢了它，即使数据库还在，保存的 API Key 和提醒渠道的
Token 也读不出来。

Railway 的出口 IP 在重新部署后可能变化，绑定了 IP 的交易所 Key 可能会失效。只有当你的 Railway 套餐给服务提供固定出口
IP 时才绑定；否则 IP 白名单留空（Key 依然是只读的）。

### 自己的服务器（Docker）

```bash
git clone https://github.com/beyond009/sealpilot.git && cd sealpilot
docker compose up -d --build
docker compose logs sealpilot | grep "setup token"
```

打开 `http://127.0.0.1:8080`，输入日志里的初始化口令，设置管理员密码。

- 界面只监听 `127.0.0.1`。要从别处访问，在前面加一个带 HTTPS 的反向代理（Caddy、nginx），或者用 SSH 隧道：
  `ssh -L 8080:127.0.0.1:8080 your-server`。走 HTTPS 时设置 `SEALPILOT_SECURE_COOKIE=true`。
- `data/` 是数据库，`secrets/master.key` 是加密 API Key 和渠道 Token 的主密钥。**两者分开备份。**

## 开始使用

1. **添加交易所账户**，Key 只勾 **读取** 权限：
   - OKX：API → 创建 API Key → 权限只选"读取" → 绑定 IP。
   - 币安：API 管理 → 创建 API → 只勾"允许读取" → 限制只对受信任 IP 开放。
2. **设置规则**，以及交易日所在时区和提醒语言。
3. **添加提醒渠道**，发一条测试消息。

也可以在服务器的命令行里通过管道添加 Key，Key 不会出现在命令行和历史记录里。它和网页表单一样会做只读检查并首次同步；
环境变量要和服务保持一致：

```bash
printf 'KEY=...\nSECRET=...\nPASSPHRASE=...\n' | sealpilot add-account okx "OKX"
```

浏览器推送要求页面通过 HTTPS（或 localhost）打开；iPhone 要先把页面添加到主屏幕。

## 配置

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `SEALPILOT_BIND` | `127.0.0.1:8080` | 监听地址（Docker 镜像里是 `0.0.0.0:8080`）。 |
| `SEALPILOT_DATA_DIR` | `data` | SQLite 数据库所在目录（Docker 镜像里是 `/app/data`）。 |
| `SEALPILOT_MASTER_KEY` | — | 主密钥本身：32 字节的 base64，或 64 位十六进制。优先于密钥文件。 |
| `SEALPILOT_MASTER_KEY_FILE` | `secrets/master.key` | 没设 `SEALPILOT_MASTER_KEY` 时使用；首次启动自动生成（权限 600）。 |
| `SEALPILOT_SECURE_COOKIE` | `false` | 通过 HTTPS 访问时设为 `true`。 |

## 安全

- **只读设计**：交易所客户端只实现了读取接口；带交易、划转或提币权限的 Key 在添加时就会被拒绝。
- 保存的密钥用 AES-256-GCM 加密，并与所在数据行绑定。
- 只有一个管理员账户，argon2 密码哈希，HttpOnly + SameSite=Strict 会话 Cookie，登录失败限速，
  严格的 Content-Security-Policy，**不上报任何数据**。

安全问题请通过仓库的 Security Advisories 私下报告。

## 开发

```bash
cd web && npm ci && npm run build && cd ..   # 服务端会内嵌 web/dist
cargo test && cargo run -p sealpilot
cd web && npm run dev                        # 前端热更新，/api 代理到 :8080
```

`scripts/check-leaks.sh` 是防止误提交密钥的 pre-commit 检查。安装：
`ln -s ../../scripts/check-leaks.sh .git/hooks/pre-commit`；把 `SEALPILOT_DENYLIST` 指向一个你自己的禁止提交词表
（放在仓库外面）。

## 许可证

[MIT](LICENSE)
