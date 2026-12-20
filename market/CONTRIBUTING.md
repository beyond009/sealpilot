# Contributing a plugin / 提交插件

[中文](#中文) · [English](#english)

## English

### 1. Build a plugin

```sh
sp-plugin new acme.heatmap --world analyzer        # add --client for UI, --storage for tables
cd acme-heatmap
cargo generate-lockfile                             # commit Cargo.lock
sp-plugin build .                                   # pinned toolchain, reproducible flags
sp-plugin lint .
sp-plugin inspect target/sp-plugin/plugin.wasm --manifest plugin.toml
sp-plugin pack . -o acme.heatmap-0.1.0.spx          # try it in SealPilot's developer mode
```

Requirements, all checked by CI:

- `kind = "wasm"` and a `world`; only WASM plugins are listed.
- An id outside the official prefixes (`sealpilot.` `exchange.` `llm.`
  `notify.` `rules.` `ai.` `journal.` `kernel.` `health.` `mcp.` `sync.`
  `trial.` `bench.` `import.` `export.`). Use your own namespace,
  e.g. `yourname.heatmap`.
- An OSI-approved licence of your choice (SPDX id) and a public repository.
  Your plugin's licence is yours to pick: the SDK it builds on (`sealpilot-plugin`,
  the WIT package, `@sealpilot/plugin-client`, `@sealpilot/ui`, `sp-plugin`) is
  Apache-2.0, and a plugin that uses only that interface is not a derivative work
  of SealPilot's AGPL-3.0 core.
- `rust-toolchain.toml` with an exact version (`channel = "1.100.1"`) and a
  committed `Cargo.lock`. A `client/` needs `package.json`,
  `package-lock.json` (the first `sp-plugin build` creates it; commit it) and
  a `build` script writing `client/dist/index.js`.
- Dependencies from crates.io or git, none on a local path outside the
  repository: CI has only your repository. A project created with
  `sp-plugin new --sdk-path` must switch the SDK back to the git dependency
  (`sp-plugin lint` warns with `build/path-dependency`).
- Two builds of the same commit give the same bytes.
- Migrations only touch tables named `p_<id>__*` (dots and dashes become `_`).
- The browser bundle has no `eval`, `new Function`, remote scripts or cookie access.

### 2. Open a pull request

Add one file, `plugins/<id>.toml`:

```toml
repo = "https://github.com/you/acme-heatmap"
commit = "<full 40-character commit SHA>"
version = "0.1.0"          # equal to plugin.toml
category = "analytics"     # analytics journal risk notifications ai integrations ui utilities
```

Fill in the pull request template. Change nothing else in the same PR.

### 3. Updates

Every new version is a new PR that changes `commit` and `version`. The
**Marketplace report** comment shows the permission diff. Widened permissions
need a full review, and users who installed the plugin consent again.

### 4. Removal

Open a PR deleting your entry to delist the plugin. Released versions stay
downloadable but leave the index. To stop installed copies too, ask for a
revocation in the PR.

## 中文

### 1. 编写插件

```sh
sp-plugin new acme.heatmap --world analyzer        # 需要界面加 --client，需要数据表加 --storage
cd acme-heatmap
cargo generate-lockfile                             # 提交 Cargo.lock
sp-plugin build .                                   # 固定工具链、可复现构建
sp-plugin lint .
sp-plugin inspect target/sp-plugin/plugin.wasm --manifest plugin.toml
sp-plugin pack . -o acme.heatmap-0.1.0.spx          # 可在 SealPilot 开发者模式中试装
```

CI 会检查以下要求：

- `kind = "wasm"` 并声明 `world`；市场只收录 WASM 插件。
- id 不使用官方保留前缀（`sealpilot.` `exchange.` `llm.` `notify.` `rules.`
  `ai.` `journal.` `kernel.` `health.` `mcp.` `sync.` `trial.` `bench.` `import.` `export.`），请使用自己的命名空间，例如 `yourname.heatmap`。
- 你自己选择的 OSI 认可开源许可证（SPDX 标识）和公开仓库。插件用什么许可证由你决定：
  它所依赖的 SDK（`sealpilot-plugin`、WIT 接口、`@sealpilot/plugin-client`、`@sealpilot/ui`、
  `sp-plugin`）采用 Apache-2.0；只通过这套接口与内核交互的插件不是 SealPilot AGPL-3.0 核心的衍生作品。
- `rust-toolchain.toml` 固定到具体版本（`channel = "1.100.1"`），并提交
  `Cargo.lock`。有 `client/` 时需要 `package.json`、`package-lock.json`（第一次
  `sp-plugin build` 会生成，请提交）和写出 `client/dist/index.js` 的 `build` 脚本。
- 依赖来自 crates.io 或 git，不能指向仓库之外的本地路径：CI 只有你的仓库。
  用 `sp-plugin new --sdk-path` 创建的项目，发布前要把 SDK 改回 git 依赖
  （`sp-plugin lint` 会给出 `build/path-dependency` 警告）。
- 同一提交构建两次，结果逐字节相同。
- 迁移只能操作 `p_<id>__*` 表（点和短横线换成 `_`）。
- 浏览器代码中没有 `eval`、`new Function`、远程脚本或 cookie 访问。

### 2. 提交 PR

只新增一个文件 `plugins/<id>.toml`（格式见上方英文部分），填写 PR 模板，
同一个 PR 中不要修改其他文件。

### 3. 更新

每个新版本都是一个新 PR，修改 `commit` 和 `version`。**Marketplace report**
评论会列出权限变化；权限扩大需要完整审核，已安装的用户需要重新授权。

### 4. 下架

提交删除条目的 PR 即可下架。已发布的版本仍可下载，但不再出现在索引中。
如需让已安装的副本停用，请在 PR 中申请吊销。
