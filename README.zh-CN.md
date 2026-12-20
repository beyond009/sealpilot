<div align="center">

<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/logo-horizontal-dark.svg">
    <img src="docs/brand/logo-horizontal-light.svg" alt="SealPilot" height="64">
  </picture>
</h1>

<h3>你定的交易规矩，它替你盯着。</h3>

**自己部署的加密货币合约交易日志和风控助手。**<br>
装在你自己的服务器上，用只读 Key 连交易所；你一破自己定的规矩，它马上提醒，还会算出每次破规矩让你付出了多少。

[![CI](https://github.com/beyond009/sealpilot/actions/workflows/ci.yml/badge.svg)](https://github.com/beyond009/sealpilot/actions/workflows/ci.yml)
[![最新版本](https://img.shields.io/github/v/release/beyond009/sealpilot?sort=semver&label=release)](https://github.com/beyond009/sealpilot/releases)
[![License: AGPL-3.0, SDK Apache-2.0](https://img.shields.io/badge/license-AGPL--3.0%20%7C%20SDK%20Apache--2.0-blue.svg)](#许可证)
[![GHCR 上的容器镜像](https://img.shields.io/badge/image-ghcr.io-24344a?logo=docker&logoColor=white)](docs/railway.md#prebuilt-image)

**[在线演示](https://app.sealpilot.org)** · [官网](https://sealpilot.org/zh/) · [文档](#文档) · [部署](#快速开始)

[English](README.md) · 简体中文

[![Deploy on Railway](https://railway.com/button.svg)](https://railway.com/new/template/gHUcG5?utm_medium=integration&utm_source=button&utm_campaign=sealpilot)

<br>

<a href="https://app.sealpilot.org">
  <img src="docs/images/readme/poster-zh.webp" width="880" alt="SealPilot：实时页同时盯着多个交易所的持仓（演示数据，交易是虚构的）">
</a>

<sub>本页所有图片都来自演示版：交易是虚构的，没有任何真实账户。</sub>

</div>

> [!NOTE]
> **还在早期。** 0.1.0 是第一个正式版本。下面列出的功能都能用，细节还在打磨；还在调整的部分见[路线图](#路线图)。

## 为什么用 SealPilot

- **规矩实时有人盯。** 单笔亏损上限、每个仓位都要挂止损、不许浮亏加仓，再加五条可选规则。交易所私有推送一报告成交、止损变化或强平风险，几秒内就重新检查；每分钟还有一次轮询兜底。提醒发到你平时就在看的地方。
- **破规矩的代价，一目了然。** 每笔平仓都对照你的规则检查，面板给每个坏习惯标上价钱：破了这条规则的交易赚了多少、亏了多少，旁边就是一条规则都没破的交易的成绩。
- **天生只读。** 能交易、划转或提币的 Key 在添加时就被拒绝，之后每 24 小时再查一次。代码里没有任何下单接口，也没有任何权限能开出下单能力。
- **自己部署，而且很轻。** 一个 Rust 程序（网页界面已内置）加一个 SQLite 文件。实际运行约占 44 MB 内存，小 VPS
  就够用。没有遥测，不用注册任何账号，你没配置的地方一个字节也不发。
- **AI 想用才用。** 所有 AI 功能在你添加模型接口之前都是关着的：OpenAI 兼容接口（DeepSeek、通义千问、Kimi、智谱
  GLM、OpenRouter 等）、Anthropic 或 Gemini，用你自己的 Key。发给模型之前账户名称会被替换掉，保存的 Key 永远不会发出去。

## 截图

想亲手试试就打开[在线演示](https://app.sealpilot.org)：完全在浏览器里运行，交易都是虚构的。图片会跟随你的 GitHub
主题（浅色或深色）。

<table>
  <tr>
    <td width="75%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/readme/live-zh-dark.webp">
        <img src="docs/images/readme/live-zh-light.webp" width="600" alt="实时页：今日已实现盈亏对比单日亏损上限、各账户、持仓的止损覆盖情况">
      </picture>
      <p align="center"><b>实时</b>：今天的盈亏离单日上限还有多远、每个账户的情况、每个仓位的止损盖住了多少。</p>
    </td>
    <td width="25%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/readme/phone-zh-dark.webp">
        <img src="docs/images/readme/phone-zh-light.webp" width="200" alt="安装到手机上的应用，实时标签页">
      </picture>
      <p align="center"><b>手机应用</b>：从浏览器安装，断网也能打开。</p>
    </td>
  </tr>
</table>

<table>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/readme/dashboard-zh-dark.webp">
        <img src="docs/images/readme/dashboard-zh-light.webp" width="420" alt="面板：违反每条规则的代价">
      </picture>
      <p align="center"><b>面板</b>：违反每条规则付出了多少。</p>
    </td>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/readme/ai-zh-dark.webp">
        <img src="docs/images/readme/ai-zh-light.webp" width="420" alt="AI 问答：回答亏损主要来自哪里，附违规代价表">
      </picture>
      <p align="center"><b>AI 问答</b>（需手动开启）：直接问你自己的交易记录。</p>
    </td>
  </tr>
</table>

## 功能

### 支持的交易所

<table>
  <tr>
    <td align="center" width="10%"><img src="docs/images/readme/ex-okx.png" width="40" height="40" alt=""><br><sub>OKX</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-binance.png" width="40" height="40" alt=""><br><sub>币安</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-bybit.png" width="40" height="40" alt=""><br><sub>Bybit</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-gate.png" width="40" height="40" alt=""><br><sub>Gate</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-hyperliquid.png" width="40" height="40" alt=""><br><sub>Hyperliquid</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-bitget.png" width="40" height="40" alt=""><br><sub>Bitget<br>Beta</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-deribit.png" width="40" height="40" alt=""><br><sub>Deribit<br>Beta</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-coinbase.png" width="40" height="40" alt=""><br><sub>Coinbase<br>Beta</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-kraken.png" width="40" height="40" alt=""><br><sub>Kraken 合约<br>Beta</sub></td>
    <td align="center" width="10%"><img src="docs/images/readme/ex-tastytrade.png" width="40" height="40" alt=""><br><sub>tastytrade<br>Beta</sub></td>
  </tr>
</table>

<sub>交易所名称和标志归其所有者所有，仅用于标明 SealPilot 支持的交易平台。标 Beta 的接入较新，实际使用得还不多。</sub>

<details>
<summary>具体支持哪些账户和产品</summary>

- **OKX**；**币安**统一账户和 U 本位合约；**Bybit** 统一账户；**Gate** U 本位合约；**Hyperliquid**（只要钱包地址，不要 Key）。
- **Bitget** U 本位合约，经典账户和统一账户都支持。
- **Deribit** BTC/ETH 永续与交割合约，币本位和 USDC 结算；期权持仓在实时页只读显示。
- **Coinbase** Advanced Trade：美国期货（含永续式期货）以及美元现货成交。
- **Kraken 合约**：永续和交割合约。2027 年 3 月 1 日起，实时推送需要再提供一个 kraken.com 上创建的 Key（[原因](docs/kraken-websocket.md)，英文）。
- **tastytrade**（美国券商，Beta）：股票和 ETF 的持仓、止损、委托和成交。暂不读取期权和期货。[设置方法](docs/tastytrade.zh-CN.md)。

币安和 Bybit 拒绝美国的服务器。

</details>

<details>
<summary>历史数据能拿到多久</summary>

- OKX 能拿到全部已平仓位；加仓、吃单/挂单等成交细节只有最近三个月。
- 币安接口只保留约半年的成交。更早的用账户里的 **下载完整历史**（币安按年生成文件，每月只允许申请几次，SealPilot
  每年只申请一次、失败不重试），或者 **导入文件**，上传你从网页导出的历史文件。
- Bitget 接口保留 90 天的成交、资金费和已平仓位，首次同步读取这 90 天。经典账户用 Bitget 的平仓记录（含手续费和资金费）；统一账户由成交重建。
- Deribit 首次同步读取一年的合约成交、交割和永续资金费，按每笔成交时的指数价换算成美元（币本位的盈亏和手续费以 BTC 或 ETH 结算）。
- Deribit 期权暂不进历史：SealPilot 的交易记录还没有期权类型（行权价、到期日、权利金），所以期权只作为持仓在实时页只读显示，期权成交不进看板（但计入当日已实现盈亏，用于每日亏损上限；永续和交割合约是完整的）。

</details>

### 能做什么

| | |
| --- | --- |
| **实时监控** | 每分钟读一次持仓、止损和挂单；交易所私有推送一报告成交、止损变化或强平风险，几秒内再查一次。 |
| **规则** | 单笔亏损上限、总风险上限、单日亏损上限、最长持仓时间、同方向最多仓位、盈利后暂停、必须挂止损、不许浮亏加仓。每条都可以单独关闭。 |
| **自定义规则** | 用 JavaScript 写自己的规则，可以手写，也可以把[规则说明](docs/custom-rules.md)交给任意 AI 来写。启用前先拿过去的交易测一遍；规则在沙箱里运行，只能读数据和发提醒。 |
| **提醒** | Telegram、Discord、邮件（SMTP）、Resend、企业微信群机器人、Server酱、PushPlus，以及推送到浏览器和手机（Web Push），中英文都行。自检功能会让一笔 `[TEST]` 交易走完整条链路。 |
| **历史面板** | 每小时同步已平仓位，手续费和资金费都是真实数据：资金曲线、月度盈亏、最大亏损、持仓时长、多空对比、品种、成本、可排序的交易列表，以及违反每条规则的代价。 |
| **日志和验证期** | 每笔交易的笔记、标签和计划（含止损）；验证期按执行和结果给一段时间的交易打分，再决定要不要加仓位。 |
| **每日日报** | 在你设定的时间发送：当天已实现盈亏、平仓交易和违反的规则、止损没覆盖全部仓位的持仓、当天的提醒。 |
| **导入和导出** | 导入 CSV 和 XLSX（认得各交易所的导出格式，其他文件可以手动对应列），把交易和成交导出成 CSV/XLSX，按币种的年度汇总和可打印的年度复盘。[详情](docs/import-export.md)（英文）。 |
| **手机应用** | 作为 PWA 安装，底部有标签栏；断网也能打开，只读显示最近一次的实时、面板和交易数据。[详情](#安装到手机)。 |
| **加密备份** | 每天做快照，压缩后用 [age](https://age-encryption.org) 按你的公钥加密，存在本地、私有 GitHub 仓库，或通过 SSH 拉回自己电脑，恢复前会校验。[详情](docs/deploy.md#encrypted-backups)（英文）。 |
| **AI（需手动开启）** | 问答交易记录、单笔复盘、定制规则、日报点评、每周复盘、提醒后的建议、"似曾相识"（相似的历史交易）、心态打卡（可选配合 iPhone 快捷指令上传的睡眠和 HRV）。[AI 是怎么评测的](docs/ai-eval.md)（英文）。 |
| **MCP 服务** | 让外部 AI 代理读取你的交易记录；创建访问令牌之前不开放。 |
| **插件内核** | 一个小内核之外，一切都是插件，可以在运行时开关、不用重启。第三方插件是沙箱里的 WebAssembly，用签名包安装；公开的插件市场**即将推出**。[自己写一个](#编写插件)。 |

## 快速开始

服务器要放在交易所支持的地区：**币安对美国 IP 返回 HTTP 451。**

### Railway

[![Deploy on Railway](https://railway.com/button.svg)](https://railway.com/new/template/gHUcG5?utm_medium=integration&utm_source=button&utm_campaign=sealpilot)

模板会构建镜像，并自动配好存放数据库的存储卷、自动生成的 `SEALPILOT_MASTER_KEY`，以及 `*.up.railway.app` 域名和
HTTPS。要连币安的话，首次部署前把区域改成 **EU West** 或 **Southeast Asia**。部署好后在 **Deploy Logs** 里找到
`setup token`，打开域名，设置管理员密码。主密钥、备份、固定出口 IP 和更新见 [docs/railway.md](docs/railway.md)（英文）。

### Docker

```bash
git clone https://github.com/beyond009/sealpilot.git && cd sealpilot
docker compose up -d --build
docker compose logs sealpilot | grep "setup token"
```

打开 `http://127.0.0.1:8080`，输入初始化口令，设置管理员密码。每个正式版本还会在 `ghcr.io/beyond009/sealpilot`
发布构建好的镜像（amd64 和 arm64）。

- 界面只监听 `127.0.0.1`。**不需要自己的域名**：可以用 SSH 隧道（`ssh -L 8080:127.0.0.1:8080 your-server`）或
  Tailscale，也可以给自己的域名加 HTTPS 反向代理。手机上安装 App 需要 HTTPS。所有方式见
  [docs/deploy.md](docs/deploy.md#reaching-the-ui-do-you-need-a-domain)。
- `data/` 是数据库，`secrets/master.key` 是加密 API Key 和渠道 Token 的主密钥。**两者分开备份。**
- 时区、容器里的用户、在容器里执行命令：见 [docs/deploy.md](docs/deploy.md#docker)（英文）。

### 可执行文件 + systemd

每个正式版本都提供 Linux x86_64 和 aarch64（Graviton、Ampere 等 ARM 服务器）可执行文件和校验值，按
`uname -m` 选择：

```bash
asset=sealpilot-linux-$(uname -m)   # sealpilot-linux-x86_64 或 sealpilot-linux-aarch64
base=https://github.com/beyond009/sealpilot/releases/latest/download
curl -fLO "$base/$asset" -fLO "$base/$asset.sha256" && sha256sum -c "$asset.sha256"
```

[docs/deploy.md](docs/deploy.md)（英文）会带你用独立用户装到 systemd 下，之后一条命令升级（部署脚本会按服务器架构
选对文件）、失败自动回滚，还有加密备份和外部心跳检测。

<details>
<summary>从源码运行</summary>

需要 Rust（stable）和 Node.js 22 或更高版本。

```bash
git clone https://github.com/beyond009/sealpilot.git && cd sealpilot
(cd web && npm ci && npm run build)     # 服务端会内嵌 web/dist
cargo run --release -p sealpilot        # 监听 127.0.0.1:8080，并打印初始化口令
```

没有另外配置时，数据库在 `./data`，主密钥在 `./secrets/master.key`。

</details>

> [!IMPORTANT]
> - **备份主密钥**（`secrets/master.key` 或 `SEALPILOT_MASTER_KEY`）：在服务器以外的地方存一份，存一次就行。丢了它，即使有备份，保存的 API Key 和渠道 Token 也读不出来。
> - **使用只读 Key**，交易所支持的话再绑定服务器 IP。就算你填了能交易或提币的 Key，SealPilot 也会拒绝；但一把本来就做不了这些事的 Key，不管流落到哪里都更安全。

### 开始使用

1. **添加交易所账户**，Key 只勾 **读取** 权限（各交易所的步骤见下）。
2. **设置规则**，以及交易日所在时区和提醒语言。
3. **添加提醒渠道**，发一条测试消息。
4. 可选：在 AI 页 **添加模型接口**，开启 AI 功能。

<details>
<summary>怎么创建只读 Key</summary>

- OKX：API → 创建 API Key → 权限只选"读取" → 绑定 IP。
- 币安：API 管理 → 创建 API → 只勾"允许读取" → 限制只对受信任 IP 开放。
- Bitget：API 管理 → 创建 API Key → 系统生成 → 设置口令（Passphrase）→ 权限选"只读" → 绑定服务器 IP。经典账户和统一账户都可以。
- Deribit：Account → API → Add new key（Deribit 生成）→ 权限 Account 选"Read"、Trade 选"Read"，不要任何"Read + Write" →
  IP 白名单填服务器 IP。填入 Client ID 和 Client Secret。
- tastytrade：新建只勾选“read”权限范围的 OAuth 应用和个人授权（Grant），填入账户号码、Client Secret 和 Refresh Token。
  [详细步骤](docs/tastytrade.zh-CN.md)。

</details>

### 安装到手机

SealPilot 可以作为应用安装（PWA）。iPhone 或 iPad：Safari → 分享 → 添加到主屏幕。Android、Chrome、Edge 和桌面：用浏览器的安装提示，或应用里的 **安装应用**（侧边栏，已安装的应用在“更多”里），那里有各平台的步骤。安装后的应用底部有标签栏（实时、交易、AI、更多），断网也能打开，并显示这台设备上保留的最近一次实时、总览和交易数据，标明“离线 · 数据截至 HH:MM”，只能查看（最多保留 3 天，退出登录时删除；登录、密钥、推送设备和提醒渠道从不缓存）。有新版本时会提示重新载入。浏览器推送要求页面通过 HTTPS（或 localhost）打开；iPhone 上的通知需要 iOS 16.4 及以上，并从主屏幕打开。

## 配置

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `SEALPILOT_BIND` | `127.0.0.1:8080` | 监听地址（Docker 镜像里是 `0.0.0.0:8080`）。 |
| `SEALPILOT_DATA_DIR` | `data` | SQLite 数据库和已安装插件所在目录（Docker 镜像里是 `/app/data`）。 |
| `SEALPILOT_MASTER_KEY` | — | 主密钥本身：32 字节的 base64，或 64 位十六进制。优先于密钥文件。 |
| `SEALPILOT_MASTER_KEY_FILE` | `secrets/master.key` | 没设 `SEALPILOT_MASTER_KEY` 时使用；首次启动自动生成（权限 600）。 |
| `SEALPILOT_SECURE_COOKIE` | `false` | 通过 HTTPS 访问时设为 `true`。 |
| `SEALPILOT_BACKUP_DIR` | `<数据目录>/backups` | 加密备份的写入位置（[docs/deploy.md](docs/deploy.md#encrypted-backups)）。 |
| `SEALPILOT_SOURCE_URL` | GitHub 仓库 | 应用里“源代码”链接指向的地址（AGPL-3.0）。运行修改版时设为你的源代码地址。 |

其余设置（规则、提醒渠道、模型接口、插件、插件市场索引地址、受信任的签名公钥）都在网页里配置，保存在数据库中。

### 命令行

同一个可执行文件还带几个子命令。它们读取和服务相同的环境变量，所以要用服务的那套变量来运行（Docker 里：
`docker compose exec -u sealpilot sealpilot sealpilot …`）。

| 命令 | 说明 |
| --- | --- |
| `sealpilot` | 运行服务。 |
| `sealpilot add-account <交易所> <名称>` | 通过标准输入管道添加账户，Key 不会出现在命令行和历史记录里。和网页表单一样会做只读检查并首次同步。 |
| `sealpilot backup` | 立即做一次加密备份（[详情](docs/deploy.md#encrypted-backups)）。 |
| `sealpilot restore --from <文件> --identity <私钥>` | 校验（`--verify-only`）或恢复备份（[详情](docs/deploy.md#restore)）。 |

```bash
printf 'KEY=...\nSECRET=...\nPASSPHRASE=...\n' | sealpilot add-account okx "OKX"
```

## 安全与隐私

- **只读。** 交易所客户端只实现了读取接口；带交易、划转或提币权限的 Key 在添加时就会被拒绝，已保存的 Key 在每次启动时和之后每 24 小时都会重新检查。内核没有下单接口，也没有任何权限能授予下单能力。
- **密钥加密保存。** API Key、渠道 Token 和模型 Key 用主密钥以 AES-256-GCM 加密，并与所在数据行绑定，只在使用的那一刻于内核中解开。
- **密钥不进入插件。** 交易所请求由内核签名，Token 由内核放进发出的请求；放入密钥后再检查目标地址，并清除响应里回显的密钥。
- **不把秘密发给模型。** 每个模型请求都经过内核的隐私过滤：账户名称换成中性名字，看起来像已保存密钥的内容直接拒绝。插件无法绕过。
- **插件沙箱。** 第三方插件是 WebAssembly 组件：没有 WASI，每次调用限时 2 秒、内存上限 64 MiB。每次宿主调用都按插件清单里的权限检查，这些权限在安装时由你确认；网络只允许 https 访问清单列出的主机，内网和回环地址一律拒绝。插件的前端运行在不透明源的 `<iframe sandbox="allow-scripts">` 里，不能联网，只能通过按权限检查的消息桥与页面通信。
- **签名包。** 插件包的签名必须能被市场公钥或你自己添加的公钥验证通过才能安装；写入任何文件之前先校验哈希、清单和 WASM 导入。
- **应用本身。** 只有一个管理员账户，argon2 密码哈希，HttpOnly + SameSite=Strict 会话 Cookie，登录失败限速，严格的 Content-Security-Policy，**不上报任何数据**。

安全问题请私下报告，见 [SECURITY.md](SECURITY.md)（英文）。

## 工作原理

```mermaid
flowchart LR
  ex["交易所<br/>只读 Key"] -->|"REST + 私有推送"| sp["<b>sealpilot</b>，跑在你自己的服务器上<br/>一个 Rust 程序 + 一个 SQLite 文件"]
  sp -->|"提醒、日报"| ch["提醒渠道<br/>Telegram · Discord · 邮件 · 企业微信 · Web Push · …"]
  sp <-->|"网页、手机应用"| you["你"]
  sp -.->|"需手动开启 · 账户名已替换 · 不含 Key"| llm["你选的模型服务"]
```

程序内部，一个小内核负责身份、加密的密钥、存储、交易数据、事件、权限和审计；其余一切都是插件。

```mermaid
flowchart LR
  subgraph app["sealpilot（一个进程）"]
    direction LR
    kernel["内核<br/>身份 · 密钥库 · 存储<br/>交易数据 · 事件<br/>权限 · 审计 · 模型网关"]
    builtin["内置插件<br/>（Rust，编译进程序）<br/>exchange.* · rules.* · notify.*<br/>llm.* · ai.* · journal.* · mcp"]
    wasm["WASM 宿主<br/>（wasmtime，无 WASI）"]
    proc["进程桥<br/>（JSON-RPC，开发者模式）"]
    builtin --> kernel
    wasm --> kernel
    proc --> kernel
  end
  third["第三方插件<br/>.spx：组件 + 清单<br/>+ 前端代码"] --> wasm
  ext["你自己的程序"] --> proc
  ui["网页界面<br/>插槽：官方插件在页面内，<br/>其他插件在沙箱 iframe 里"] <--> app
  kernel --> ex["交易所（只读）"]
  kernel --> net["仅允许的主机"]
```

- **内核**：插件拿到一个 `Ctx`；它注册的一切（路由、定时器、监听、服务、界面插槽）都是"效果"，插件停止时自动撤销。
- **三种插件，一套权限**：内置 Rust 插件（官方，在本仓库）、WASM 组件（任何人，沙箱运行）和外部进程（仅开发者模式，不在沙箱里）。
- **清单**（`plugin.toml`）：id、版本、类型、权限（如 `read:trades`、`net:api.example.com`、`llm:use`、
  `ui:dashboard.card`）、监听和发出的事件、提供的服务。
- **前端部分**：用 [`@sealpilot/plugin-client`](web/packages/plugin-client/README.md) 写
  `definePlugin({ apply(ctx) { ctx.slots.register(...) } })`。

完整设计见 [RFC 0001](docs/rfc/0001-plugins.md)（英文）。

### 编写插件

```bash
cargo install --path crates/sp-plugin --features wasm
sp-plugin new acme.heatmap --world analyzer
cd acme-heatmap && cargo generate-lockfile
sp-plugin build . && sp-plugin lint .
sp-plugin pack . -o acme.heatmap-0.1.0.spx && sp-plugin test acme.heatmap-0.1.0.spx
```

WASM 访客 SDK、iframe 界面、权限，以及用自己的签名公钥安装的完整步骤见
[docs/plugins/getting-started.md](docs/plugins/getting-started.md)（英文）。示例在 [plugins-examples/](plugins-examples/)。想用任意语言快速做原型，见[进程插件协议](docs/plugins/process-protocol.md)（英文）。

### 插件市场

**即将推出。** 流程已经做好：一个公开的市场仓库，插件通过固定到某个提交的 PR 上架，CI 可复现地重新构建并检查（WASM 导入、`cargo-deny`、恶意行为测试、隐私探测、权限差异），经人工审核后签名。SealPilot 只在你打开市场页时获取索引。市场仓库和签名密钥已经就绪，但仓库尚未公开，所以实际部署里市场页会提示尚未公开；演示版里显示的是示例索引。模板和审核规则见
[market/](market/README.md)。

## 路线图

按 [RFC 0001](docs/rfc/0001-plugins.md#13-phases-and-acceptance) 的阶段：

- [x] 内核、效果、服务、事件、存储命名空间、审计
- [x] 模型接口、AI 功能、MCP、健康数据和交易日志（笔记、标签、计划）改为内置插件
- [x] 规则引擎（`rules.core`、`rules.custom`）和提醒渠道（`notify.*`）改为内置插件
- [x] 交易所、历史同步、导入、导出和验证期改为内置插件
- [x] WASM 宿主、访客 SDK、`sp-plugin`、签名的 `.spx` 包、进程插件、前端沙箱
- [x] 启动时和之后每 24 小时重新检查已保存 Key 是否只读
- [ ] 实时监控和提醒发送改为经由规则插件和提醒渠道插件
- [ ] 公开的插件市场仓库、签名密钥和索引
- [ ] 以 WASM 插件形式支持更多交易所和 AI 工具

## 文档

文档目前只有英文版。

| 文档 | 内容 |
| --- | --- |
| [自己部署](docs/deploy.md) | systemd、Docker、怎么访问界面、升级和回滚、加密备份与恢复、心跳检测 |
| [Railway](docs/railway.md) | 模板、主密钥、固定出口 IP、备份、更新 |
| [自定义规则](docs/custom-rules.md) | JavaScript 规则说明（也可以直接交给 AI 写规则） |
| [导入和导出](docs/import-export.md) | 支持的文件、列对应、导出格式、年度复盘 |
| [编写插件](docs/plugins/getting-started.md) | SDK、`sp-plugin`、权限、iframe 界面、签名；[进程插件协议](docs/plugins/process-protocol.md) |
| [AI 评测](docs/ai-eval.md) | AI 功能怎么测试和打分，以及结果 |
| [测试](docs/testing.md) | 单元测试、golden 测试和浏览器端到端测试 |
| [许可](docs/licensing.md) | 每个目录用哪种许可证 |
| [RFC 0001](docs/rfc/0001-plugins.md) | 插件架构 |
| [品牌](docs/brand/README.md) | 标志和配色 |

## 参与贡献

欢迎提 issue 和 PR，请先阅读 [CONTRIBUTING.md](CONTRIBUTING.md)（英文）。每个提交都要带
[DCO](https://developercertificate.org/) 签名（`git commit -s`），不需要签 CLA。面向用户的文字都有中英文两份，改动时请一起更新。请遵守[行为准则](CODE_OF_CONDUCT.md)；变更记录见 [CHANGELOG.md](CHANGELOG.md)。

插件请放在各自的仓库里（市场开放后提交到插件市场），而不是本仓库：从
[docs/plugins/getting-started.md](docs/plugins/getting-started.md)、[示例](plugins-examples/)和插件市场的
[CONTRIBUTING](market/CONTRIBUTING.md) 开始。

## 许可证

SealPilot 是自由软件，分两种许可证：

| 部分 | 许可证 |
| --- | --- |
| **应用本身**：服务端、内核、内置插件和网页端 | [GNU Affero 通用公共许可证 v3.0](LICENSE)（`AGPL-3.0-only`） |
| **插件 SDK**：`sp-plugin`、访客 SDK `crates/plugin-guest`、WIT 接口 `wit/`、`@sealpilot/plugin-client`、`@sealpilot/ui`、`plugins-examples/` 里的示例和 `market/` 市场模板 | [Apache 许可证 2.0](LICENSE-APACHE) |

- **应用本身**：自己使用、修改、部署都不受限制。如果你**把 SealPilot 作为网络服务提供给其他人使用**（包括修改过的版本），就必须向这些用户提供你所运行版本的对应源代码。应用在登录页链接到源代码；运行修改版时，请把 `SEALPILOT_SOURCE_URL`
  指向你的源代码。
- **插件 SDK**：按这种划分，只通过 WIT/SDK 接口与内核交互的插件不是核心的衍生作品：**插件作者可以自行选择许可证。**

细节以及各目录的许可证见 [docs/licensing.md](docs/licensing.md)。字体、标志、商标和依赖见
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

## 致谢

SealPilot 建立在 [Rust](https://www.rust-lang.org)、[Tokio](https://tokio.rs)、[axum](https://github.com/tokio-rs/axum)、
[SQLx](https://github.com/launchbadge/sqlx) 与 [SQLite](https://sqlite.org)、[Wasmtime](https://wasmtime.dev)、
[age](https://age-encryption.org)、[React](https://react.dev)、[Vite](https://vite.dev) 以及
[Archivo](https://github.com/Omnibus-Type/Archivo) 字体之上。感谢所有构建它们的人；完整列表见
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

**商标。** SealPilot 的名称和标志归 SealPilot 项目所有。交易所名称和标志归其所有者所有，仅用于标明 SealPilot
支持的交易平台；SealPilot 与这些交易所没有任何关联，也未获得它们的背书。
