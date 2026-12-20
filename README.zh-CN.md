<div align="center">

# SealPilot

**自己部署的加密货币合约交易日志和风险监控。**
把全部交易历史做成面板，违反自己的规则时实时提醒，每天一份日报。
跑在你自己的服务器上，只读 Key 不出服务器。

[English](README.md) · 简体中文 · [在线演示](https://app.sealpilot.org)

[![Deploy on Railway](https://railway.com/button.svg)](https://railway.com/new/template/gHUcG5?utm_medium=integration&utm_source=button&utm_campaign=sealpilot)
&nbsp;
[![CI](https://github.com/beyond009/sealpilot/actions/workflows/ci.yml/badge.svg)](https://github.com/beyond009/sealpilot/actions/workflows/ci.yml)
&nbsp;
[![License: AGPL-3.0, SDK Apache-2.0](https://img.shields.io/badge/license-AGPL--3.0%20%7C%20SDK%20Apache--2.0-blue.svg)](#许可证)

</div>

---

## 目录

- [为什么](#为什么)
- [截图](#截图)
- [功能](#功能)
- [快速开始](#快速开始)：[Docker](#docker) · [Railway](#railway) · [从源码运行](#从源码运行)
- [开始使用](#开始使用)
- [配置](#配置)
- [安全模型](#安全模型)
- [插件架构](#插件架构)
- [编写插件](#编写插件)
- [插件市场](#插件市场)
- [路线图](#路线图)
- [参与贡献](#参与贡献)
- [许可证](#许可证)

## 为什么

SealPilot 面向在一个或多个交易所做永续合约、给自己定了规则（亏损上限、每个仓位都挂止损、不许浮亏加仓）的交易者：
它在你违反规则时提醒你，并告诉你违反规则付出了多少代价。

之所以自己部署，是因为它处理的东西很敏感：API Key 和你完整的交易记录。SealPilot 是一个可执行文件加一个 SQLite
文件，跑在你自己控制的服务器上。它对交易所只读，不会把数据发到你没配置的任何地方，也没有任何遥测。如果你开启 AI
功能，模型看到的交易数据已经去掉了账户名称，并且永远看不到任何 Key。

> **当前状态：早期开发。** 以下功能都已可用，细节还在打磨。代码正在围绕插件内核重构（[RFC 0001](docs/rfc/0001-plugins.md)，英文），
> 见[路线图](#路线图)。

## 截图

[在线演示](https://app.sealpilot.org)完全在浏览器里运行，交易数据是虚构的。

| | 浅色 | 深色 |
| --- | --- | --- |
| 实时 | <img src="docs/images/live-zh-light.webp" width="400" alt="实时页，浅色"> | <img src="docs/images/live-zh-dark.webp" width="400" alt="实时页，深色"> |
| 面板 | <img src="docs/images/dashboard-zh-light.webp" width="400" alt="面板，浅色"> | <img src="docs/images/dashboard-zh-dark.webp" width="400" alt="面板，深色"> |
| AI | <img src="docs/images/ai-zh-light.webp" width="400" alt="AI 页，浅色"> | <img src="docs/images/ai-zh-dark.webp" width="400" alt="AI 页，深色"> |
| 插件 | <img src="docs/images/plugins-zh-light.webp" width="400" alt="已安装插件，浅色"> | <img src="docs/images/plugins-zh-dark.webp" width="400" alt="已安装插件，深色"> |
| 市场（演示索引） | <img src="docs/images/market-zh-light.webp" width="400" alt="市场页，浅色"> | <img src="docs/images/market-zh-dark.webp" width="400" alt="市场页，深色"> |

## 功能

SealPilot 由一个小的核心加上插件组成。每个插件都可以在运行时开关，不用重启。

### 核心

| | |
| --- | --- |
| **账户** | OKX、币安统一账户、币安 U 本位合约、Bybit 统一账户、Gate U 本位合约、Bitget U 本位合约（经典账户和统一账户）、Deribit BTC/ETH 永续与交割合约（币本位和 USDC 结算；期权持仓在实时页只读显示）、Hyperliquid（只要钱包地址，不要 Key）、Coinbase Advanced Trade（美国期货，含永续式期货，以及美元现货成交）、Kraken 合约（永续和交割合约）。能交易或提币的 Key 会被直接拒绝。币安和 Bybit 拒绝美国的服务器。 |
| **历史面板** | 每小时同步已平仓位：资金曲线、月度盈亏、最大亏损、持仓时长、多空对比、品种、成本，以及可排序的交易列表。每笔交易都对照你的规则检查，能看到违反每条规则的代价。 |
| **规则** | 单笔亏损上限、总风险上限、单日亏损上限、最长持仓时间、同方向最多仓位、盈利后暂停、必须挂止损、不许浮亏加仓。每条都可以单独关闭。 |
| **自定义规则** | 用 JavaScript 写自己的规则，可以手写，也可以把[规则说明](docs/custom-rules.md)交给任意 AI 来写。启用前先用过去的交易测试。规则在沙箱里运行，只能读数据和发提醒。 |
| **实时监控** | 每分钟读取一次持仓、止损和挂单；交易所私有推送一有成交、止损变化或强平风险就立刻再查。 |
| **日志和验证期** | 每笔交易的笔记、标签和计划（含止损）；验证期按执行和结果给一段时间的交易打分，再决定要不要加仓位。 |
| **每日日报** | 在你设定的时间发送：当天已实现盈亏、平仓交易和违反的规则、止损没覆盖全部仓位的持仓、当天的提醒。 |
| **内核** | 身份、加密的密钥、存储、交易数据、事件、权限和审计日志，所有插件共用。 |

交易所、历史同步和验证期目前还在核心里，实时监控也还自己检查规则、发送提醒；接下来会改为由插件完成（见[路线图](#路线图)）。

### 内置插件

| 分类 | 插件 |
| --- | --- |
| **提醒渠道** | Telegram、Discord、邮件（SMTP）、Resend、企业微信群机器人、Server酱、PushPlus、推送到浏览器和手机（Web Push） |
| **模型接口** | OpenAI 兼容（OpenAI、DeepSeek、通义千问、Kimi、智谱 GLM、OpenRouter 及大多数网关）、Anthropic、Google Gemini。Key 由你自己提供。 |
| **AI 功能** | 问答交易记录、单笔复盘、定制规则、日报点评、每周复盘、提醒后的建议、"似曾相识"（相似的历史交易）、心态打卡 |
| **MCP** | MCP 服务，让外部 AI 代理读取你的交易记录；创建访问令牌之前不开放 |
| **健康** | 通过 iPhone 快捷指令上传睡眠、HRV、静息心率和步数，供心态功能使用 |

每项 AI 功能在你添加模型接口并开启之前都不会运行。第三方插件（WASM，沙箱运行）可以通过签名包安装，见[编写插件](#编写插件)。

<details>
<summary>历史数据能拿到多久</summary>

- OKX 能拿到全部已平仓位；加仓、吃单/挂单等成交细节只有最近三个月。
- 币安接口只保留约半年的成交。更早的用账户里的 **下载完整历史**（币安按年生成文件，每月只允许申请几次，SealPilot
  每年只申请一次、失败不重试），或者 **导入文件**，上传你从网页导出的历史文件。
- Bitget 接口保留 90 天的成交、资金费和已平仓位，首次同步读取这 90 天。经典账户用 Bitget 的平仓记录（含手续费和资金费）；
  统一账户由成交重建。
- Deribit 首次同步读取一年的合约成交、交割和永续资金费，按每笔成交时的指数价换算成美元（币本位的盈亏和手续费以 BTC 或 ETH 结算）。
- Deribit 期权暂不进历史：SealPilot 的交易记录还没有期权类型（行权价、到期日、权利金），所以期权只作为持仓在实时页只读显示，
  期权成交不进看板（但计入当日已实现盈亏，用于每日亏损上限；永续和交割合约是完整的）。

</details>

## 快速开始

服务器要放在交易所支持的地区：**币安对美国 IP 返回 HTTP 451。**

### Docker

```bash
git clone https://github.com/beyond009/sealpilot.git && cd sealpilot
docker compose up -d --build
docker compose logs sealpilot | grep "setup token"
```

打开 `http://127.0.0.1:8080`，输入日志里的初始化口令，设置管理员密码。

- 界面只监听 `127.0.0.1`。**不需要自己的域名**：可以用 SSH 隧道（`ssh -L 8080:127.0.0.1:8080 your-server`）或
  Tailscale，也可以给自己的域名加 HTTPS 反向代理。手机上安装 App 需要 HTTPS。所有方式见
  [docs/deploy.md](docs/deploy.md#reaching-the-ui-do-you-need-a-domain)。
- `data/` 是数据库，`secrets/master.key` 是加密 API Key 和渠道 Token 的主密钥。**两者分开备份。**
- `docker-compose.yml` 里设置了 `TZ`，改成你自己的时区。
- 容器以 root 启动，只用来把 `data/` 和 `secrets/` 交给容器里的 `sealpilot` 用户，然后以这个用户运行服务。
  在容器里执行命令也用这个用户：`docker compose exec -u sealpilot sealpilot sealpilot backup`。

### Railway

1. 点上面的 **Deploy on Railway**。模板会构建 Docker 镜像，并自动配置：
   - 挂在 `/app/data` 的存储卷，放数据库；
   - 自动生成的 `SEALPILOT_MASTER_KEY` 变量，用来加密保存的 Key；
   - `*.up.railway.app` 域名和 HTTPS。
2. 如果要连币安，首次部署前把服务的区域改成 **EU West（阿姆斯特丹）** 或 **Southeast Asia（新加坡）**
   （Settings → Deploy → Regions）：币安拒绝美国 IP。
3. 部署完成后打开 **Deploy Logs**，找到含 `setup token` 的那一行，打开服务的域名，输入这个初始化口令并设置管理员密码。

- **把 `SEALPILOT_MASTER_KEY`（Variables 页）存进密码管理器，并且永远不要改它。** 丢了它，即使数据库还在，保存的
  API Key 和提醒渠道的 Token 也读不出来。
- **备份：** 打开 Railway 的存储卷备份（Backups 页），再打开 SealPilot 自己的加密备份，传到一个私有 GitHub 仓库
  （**插件 → 备份**）。
- **交易所 Key 绑定 IP** 需要固定出口 IP，Railway 只在 Pro 套餐提供（Settings → Networking → Enable Static IPs，
  把列出的每个地址都加进白名单）。否则出口 IP 在重新部署后会变，IP 白名单留空（Key 依然是只读的）。
- **更新：** 打开项目时 Railway 会提示模板的新版本；应用后会重新构建并重启服务，中间离线几秒。

更多细节（包括在 Railway 上恢复备份）见 [docs/railway.md](docs/railway.md)。

### 从源码运行

需要 Rust（stable）和 Node.js 22 或更高版本。

```bash
git clone https://github.com/beyond009/sealpilot.git && cd sealpilot
(cd web && npm ci && npm run build)     # 服务端会内嵌 web/dist
cargo run --release -p sealpilot        # 监听 127.0.0.1:8080，并打印初始化口令
```

没有另外配置时，数据库在 `./data`，主密钥在 `./secrets/master.key`。

## 开始使用

1. **添加交易所账户**，Key 只勾 **读取** 权限：
   - OKX：API → 创建 API Key → 权限只选"读取" → 绑定 IP。
   - 币安：API 管理 → 创建 API → 只勾"允许读取" → 限制只对受信任 IP 开放。
   - Bitget：API 管理 → 创建 API Key → 系统生成 → 设置口令（Passphrase）→ 权限选"只读" → 绑定服务器 IP。经典账户和统一账户都可以。
   - Deribit：Account → API → Add new key（Deribit 生成）→ 权限 Account 选"Read"、Trade 选"Read"，不要任何"Read + Write" →
     IP 白名单填服务器 IP。填入 Client ID 和 Client Secret。
2. **设置规则**，以及交易日所在时区和提醒语言。
3. **添加提醒渠道**，发一条测试消息。
4. 可选：在 AI 页 **添加模型接口**，开启 AI 功能。

也可以在服务器的命令行里通过管道添加 Key，Key 不会出现在命令行和历史记录里。它和网页表单一样会做只读检查并首次同步；
环境变量要和服务保持一致：

```bash
printf 'KEY=...\nSECRET=...\nPASSPHRASE=...\n' | sealpilot add-account okx "OKX"
```

浏览器推送要求页面通过 HTTPS（或 localhost）打开；iPhone 要先把页面添加到主屏幕。

### 安装到手机

SealPilot 可以作为应用安装（PWA）。iPhone 或 iPad：Safari → 分享 → 添加到主屏幕。Android、Chrome、Edge 和桌面：
用浏览器的安装提示，或应用里的 **安装应用**（侧边栏，已安装的应用在“更多”里），那里有各平台的步骤。安装后的应用
底部有标签栏（实时、交易、AI、更多），断网也能打开，并显示这台设备上保留的最近一次实时、总览和交易数据，标明
“离线 · 数据截至 HH:MM”，只能查看（最多保留 3 天，退出登录时删除；登录、密钥、推送设备和提醒渠道从不缓存）。有新
版本时会提示重新载入；iPhone 上的通知需要 iOS 16.4 及以上，并从主屏幕打开。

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

## 安全模型

- **只读。** 交易所客户端只实现了读取接口；带交易、划转或提币权限的 Key 在添加时就会被拒绝。内核没有下单接口，
  也没有任何权限能授予下单能力。
- **密钥加密保存。** API Key、渠道 Token 和模型 Key 用主密钥以 AES-256-GCM 加密，并与所在数据行绑定，只在使用的那一刻于内核中解开。
- **密钥不进入插件。** 交易所请求由内核签名，Token 由内核放进发出的请求；放入密钥后再检查目标地址，并清除响应里回显的密钥。
- **不把秘密发给模型。** 每个模型请求都经过内核的隐私过滤：账户名称换成中性名字，看起来像已保存密钥的内容直接拒绝。插件无法绕过。
- **插件沙箱。** 第三方插件是 WebAssembly 组件：没有 WASI，每次调用限时 2 秒、内存上限 64 MiB。每次宿主调用都按插件清单里
  的权限检查，这些权限在安装时由你确认；网络只允许 https 访问清单列出的主机，内网和回环地址一律拒绝。插件的前端运行在
  不透明源的 `<iframe sandbox="allow-scripts">` 里，不能联网，只能通过按权限检查的消息桥与页面通信。
- **签名包。** 插件包的签名必须能被市场公钥或你自己添加的公钥验证通过才能安装；写入任何文件之前先校验哈希、清单和 WASM 导入。
- **应用本身。** 只有一个管理员账户，argon2 密码哈希，HttpOnly + SameSite=Strict 会话 Cookie，登录失败限速，
  严格的 Content-Security-Policy，**不上报任何数据**。

安全问题请私下报告，见 [SECURITY.md](SECURITY.md)。

## 插件架构

```mermaid
flowchart LR
  subgraph app["sealpilot（一个进程）"]
    direction LR
    kernel["内核<br/>身份 · 密钥库 · 存储<br/>交易数据 · 事件<br/>权限 · 审计 · 模型网关"]
    builtin["内置插件<br/>（Rust，编译进程序）<br/>notify.* · llm.* · ai.* · mcp · health"]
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

- **内核**：负责身份、密钥、存储、交易数据、事件、权限和审计。插件拿到一个 `Ctx`；它注册的一切（路由、定时器、
  监听、服务、界面插槽）都是"效果"，插件停止时自动撤销。
- **三种插件，一套权限**：内置 Rust 插件（官方，在本仓库）、WASM 组件（任何人，沙箱运行）和外部进程（仅开发者模式，不在沙箱里）。
- **清单**（`plugin.toml`）：id、版本、类型、权限（如 `read:trades`、`net:api.example.com`、`llm:use`、
  `ui:dashboard.card`）、监听和发出的事件、提供的服务。
- **前端部分**：用 [`@sealpilot/plugin-client`](web/packages/plugin-client/README.md) 写
  `definePlugin({ apply(ctx) { ctx.slots.register(...) } })`。

完整设计见 [RFC 0001](docs/rfc/0001-plugins.md)（英文）。

## 编写插件

```bash
cargo install --path crates/sp-plugin --features wasm
sp-plugin new acme.heatmap --world analyzer
cd acme-heatmap && cargo generate-lockfile
sp-plugin build . && sp-plugin lint .
sp-plugin pack . -o acme.heatmap-0.1.0.spx && sp-plugin test acme.heatmap-0.1.0.spx
```

WASM 访客 SDK、iframe 界面、权限，以及用自己的签名公钥安装的完整步骤见
[docs/plugins/getting-started.md](docs/plugins/getting-started.md)（英文）。示例在 [plugins-examples/](plugins-examples/)。
想用任意语言快速做原型，见[进程插件协议](docs/plugins/process-protocol.md)（英文）。

## 插件市场

**即将推出。** 流程已经做好：一个公开的市场仓库，插件通过固定到某个提交的 PR 上架，CI 可复现地重新构建并检查
（WASM 导入、`cargo-deny`、恶意行为测试、隐私探测、权限差异），经人工审核后签名。SealPilot 只在你打开市场页时获取索引。
市场仓库和签名密钥已经就绪，但仓库尚未公开，所以实际部署里市场页会提示尚未公开；上面的截图用的是演示版的示例索引。模板和审核规则见
[market/](market/README.md)。

## 路线图

按 [RFC 0001](docs/rfc/0001-plugins.md#13-phases-and-acceptance) 的阶段：

- [x] 内核、效果、服务、事件、存储命名空间、审计
- [x] 模型接口、AI 功能、MCP、健康数据和交易日志（笔记、标签、计划）改为内置插件
- [x] 规则引擎（`rules.core`、`rules.custom`）和提醒渠道（`notify.*`）改为内置插件
- [x] WASM 宿主、访客 SDK、`sp-plugin`、签名的 `.spx` 包、进程插件、前端沙箱
- [ ] 实时监控和提醒发送改为经由规则插件和提醒渠道插件
- [ ] 交易所、验证期和历史同步改为插件
- [ ] 每次启动时重新检查已保存 Key 是否只读（目前只在添加时检查）
- [ ] 公开的插件市场仓库、签名密钥和索引
- [ ] 以 WASM 插件形式支持更多交易所和 AI 工具

## 参与贡献

欢迎提 issue 和 PR，请先阅读 [CONTRIBUTING.md](CONTRIBUTING.md)。插件请提交到插件市场仓库，而不是本仓库。
请遵守[行为准则](CODE_OF_CONDUCT.md)。变更记录见 [CHANGELOG.md](CHANGELOG.md)。

## 许可证

SealPilot 是自由软件，分两种许可证：

- **应用本身**（服务端、内核、内置插件和网页端）采用 [GNU Affero 通用公共许可证 v3.0](LICENSE)（`AGPL-3.0-only`）。
  自己使用、修改、部署都不受限制。如果你**把 SealPilot 作为网络服务提供给其他人使用**（包括修改过的版本），就必须向这些
  用户提供你所运行版本的对应源代码。应用在登录页链接到源代码；运行修改版时，请把 `SEALPILOT_SOURCE_URL` 指向你的源代码。
- **插件 SDK**（`sp-plugin`、访客 SDK `crates/plugin-guest`、WIT 接口 `wit/`、`@sealpilot/plugin-client`、
  `@sealpilot/ui`、`plugins-examples/` 里的示例和 `market/` 市场模板）采用 [Apache 许可证 2.0](LICENSE-APACHE)。
  按这种划分，只通过 WIT/SDK 接口与内核交互的插件不是核心的衍生作品：**插件作者可以自行选择许可证。**

细节以及各目录的许可证见 [docs/licensing.md](docs/licensing.md)。字体、标志、商标和依赖见
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。交易所名称和标志归其所有者所有，仅用于标明 SealPilot 支持的交易平台。
