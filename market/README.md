# SealPilot plugins / SealPilot 插件市场

[中文](#中文) · [English](#english)

## English

The open plugin marketplace for [SealPilot](https://github.com/beyond009/sealpilot),
the self-hosted crypto trading journal. Anyone can submit a plugin; CI rebuilds
it from pinned source and checks it, people review it, and only the owner
merges. Listed plugins are WebAssembly components that run in SealPilot's
sandbox with the permissions you grant at install.

### How to submit

Open a pull request that adds `plugins/<id>.toml`:

```toml
repo = "https://github.com/you/your-plugin"
commit = "<full commit SHA>"
version = "1.0.0"
category = "analytics"
```

Step by step, with the tools: [CONTRIBUTING.md](CONTRIBUTING.md).

### What is checked

Automatically, on every pull request (`.github/workflows/check.yml`), in order:

1. the entry: schema, id grammar, reserved prefixes, pinned full commit SHA;
2. the source is cloned at exactly that commit;
3. it is built with its pinned toolchain in a container with no network;
4. it is built a second time and the packages must be byte-identical;
5. `sp-plugin lint`: manifest schema, permission grammar, kernel API major,
   OSI licence, migrations limited to the plugin's own tables, and the browser
   bundle (no `eval`, `new Function`, remote scripts, cookie access);
6. WASM imports: only `sealpilot:plugin` interfaces of its world, no WASI,
   no threads, multi-memory or memory64;
7. `cargo-deny` and `cargo-audit` on the source;
8. a hostile-behaviour suite on a test kernel (loops, memory bombs, over-reach);
9. a privacy probe (seeded labels and secrets must not leak);
10. the permission diff against the last listed version, posted as a comment;
11. size caps (8 MiB component, 16 MiB package).

By people, with [docs/review-checklist.md](docs/review-checklist.md):
permissions match the function, network hosts are justified, the description
is honest, no impersonation of SealPilot or exchanges, no obfuscation.
High-risk permissions (`secrets:*`, `net:*`, `write:rules`, `route:hook`,
`read:accounts.labels`) need two reviewers.

On merge (`release.yml`), CI rebuilds and re-checks, adds GitHub build
provenance, and after the owner's approval signs the package with the
marketplace key, publishes a GitHub Release and updates `index.json`.

### Review times

We aim for a first review within 7 days. High-risk permissions and large
updates take longer. There is no paid or expedited review.

### Trust tiers

| tier | who | how it runs |
|---|---|---|
| **official** | plugins in the SealPilot repository | built in; reserved id prefixes; UI in the page |
| **reviewed** | plugins listed here | signed by the marketplace key; hash, signature and provenance checked at install; UI in a sandboxed iframe |
| **developer** | a package you install from a file | signed by a key you added yourself; you see a warning; same sandbox and permission checks |

Permissions are enforced by the kernel for every tier; "reviewed" means people
looked at the code, not that it can do more.

### Published files

At the root of the `main` branch, committed by the release and revoke
workflows (`https://raw.githubusercontent.com/beyond009/sealpilot-plugins/main/`,
SealPilot's default index URL; reachable once this repository is public):

- `index.json` + `index.json.minisig`: every listed version with name,
  version, sha256, download URL, permissions with risk labels, repository,
  commit, licence and publication time;
- `revoked.json` + `revoked.json.minisig`: revoked plugins; SealPilot disables
  them at the next update check and tells you;
- `keys/marketplace.pub`: the minisign public key.

Each release holds `<id>-<version>.spx`, its `.minisig` and, once
attestations are on (`MARKETPLACE_ATTEST`), the `.sigstore.json` provenance
bundle. Verify by hand:

```sh
minisign -Vm acme.heatmap-1.0.0.spx -p marketplace.pub     # or: sp-plugin verify … --pubkey marketplace.pub
gh attestation verify acme.heatmap-1.0.0.spx --repo beyond009/sealpilot-plugins
```

SealPilot fetches the index only when you open the market or check for
updates. There is no telemetry.

### Licences

Each listed plugin is under the OSI-approved licence its author chose; the
index shows it. This template (workflows, scripts, schema, docs) is
Apache-2.0 ([LICENSE](LICENSE)), like the SealPilot plugin SDK.

### Reporting a malicious plugin

Open an issue, or for anything sensitive use GitHub's private vulnerability
reporting on this repository. See [docs/security.md](docs/security.md).

### Maintainers

Setting up this repository from the template, the signing key and the
published index: [docs/go-live.md](docs/go-live.md).

## 中文

[SealPilot](https://github.com/beyond009/sealpilot)（自托管加密货币交易日志）的
开放插件市场。任何人都可以提交插件：CI 从固定的源码提交重新构建并检查，人工审核，
只有所有者可以合并。上架的插件是 WebAssembly 组件，在 SealPilot 的沙箱中运行，
只拥有你安装时授予的权限。

### 如何提交

提交一个 PR，新增 `plugins/<id>.toml`（格式见上方）。详细步骤见
[CONTRIBUTING.md](CONTRIBUTING.md)。

### 检查内容

每个 PR 自动检查（`.github/workflows/check.yml`），依次为：

1. 条目：格式、id 语法、保留前缀、完整的提交 SHA；
2. 按该提交克隆源码；
3. 在无网络的容器中用固定工具链构建；
4. 再构建一次，两个包必须逐字节相同；
5. `sp-plugin lint`：清单格式、权限语法、内核 API 主版本、OSI 许可证、
   迁移只能操作插件自己的表、浏览器代码（无 `eval`、`new Function`、
   远程脚本、cookie 访问）；
6. WASM 导入：只允许所属 world 的 `sealpilot:plugin` 接口，无 WASI，
   不允许 threads、multi-memory、memory64；
7. 对源码运行 `cargo-deny` 和 `cargo-audit`；
8. 在测试内核上运行恶意行为测试（死循环、内存炸弹、越权调用）；
9. 隐私探测（预置的账户标签和密钥不得泄露）；
10. 与上一个上架版本的权限差异，以评论形式发布；
11. 大小上限（组件 8 MiB，包 16 MiB）。

人工审核按 [docs/review-checklist.md](docs/review-checklist.md)：权限与功能相符、
网络主机有正当理由、描述真实、不冒充 SealPilot 或交易所、无混淆。
高风险权限（`secrets:*`、`net:*`、`write:rules`、`route:hook`、
`read:accounts.labels`）需要两位审核者批准。

合并后（`release.yml`）CI 重新构建并再次检查，添加 GitHub 构建来源证明，
经所有者批准后用市场密钥签名，创建 GitHub Release 并更新 `index.json`。

### 审核时间

我们争取在 7 天内完成首次审核。高风险权限和较大的更新需要更久。不提供付费或加急审核。

### 信任等级

| 等级 | 来源 | 运行方式 |
|---|---|---|
| **官方** | SealPilot 仓库中的插件 | 内置；使用保留前缀；界面在页面内运行 |
| **已审核** | 本市场上架的插件 | 市场密钥签名；安装时校验哈希、签名和来源证明；界面在沙箱 iframe 中运行 |
| **开发者** | 从文件安装的插件包 | 用你自己添加的公钥签名，会显示警告；同样的沙箱和权限检查 |

所有等级的权限都由内核强制执行。"已审核"表示有人看过代码，并不表示它能做更多事。

### 发布的文件

`main` 分支根目录（由 release / revoke 工作流提交，即 SealPilot 的默认索引地址
`https://raw.githubusercontent.com/beyond009/sealpilot-plugins/main/`，本仓库公开后可访问）：
`index.json`、`revoked.json`（均附 `.minisig` 签名）；公钥在 `keys/marketplace.pub`。
每个 Release 包含 `<id>-<version>.spx`、`.minisig` 签名，以及启用来源证明（`MARKETPLACE_ATTEST`）后的
`.sigstore.json`。SealPilot 只在你打开市场或检查更新时获取索引，
没有任何遥测。

### 许可证

每个上架插件采用作者自己选择的 OSI 认可许可证，索引中会显示。本模板（工作流、脚本、
schema、文档）与 SealPilot 插件 SDK 一样采用 Apache-2.0（[LICENSE](LICENSE)）。

### 举报恶意插件

提交 issue；敏感问题请使用本仓库的 GitHub 私密漏洞报告。
详见 [docs/security.md](docs/security.md)。
