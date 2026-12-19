<!--
One plugin per PR. Change only plugins/<id>.toml.
每个 PR 只提交一个插件，只修改 plugins/<id>.toml。
-->

## Plugin / 插件

- id:
- version:
- source (repo @ commit):
- what it does, in one or two sentences / 一两句话说明功能:
- why each permission is needed / 每项权限的用途:
- for each `net:` host, what service it is and who runs it / 每个 `net:` 主机是什么服务、由谁运营:
- for an update: what changed since the last listed version / 更新内容:

## Author checklist / 作者自查

- [ ] `sp-plugin lint .` passes on the pinned commit
- [ ] `sp-plugin build .` twice gives the same `plugin.wasm` (reproducible)
- [ ] `rust-toolchain.toml` pins an exact toolchain; `Cargo.lock` is committed
- [ ] the repository's licence matches `license` in plugin.toml (OSI-approved)
- [ ] I own the repository or have the right to publish this code

## Review checklist / 审核清单 (reviewers; see docs/review-checklist.md)

- [ ] 1. Permissions match the function / 权限与功能相符
- [ ] 2. Network hosts are justified / 网络主机有正当理由
- [ ] 3. The description is honest / 描述真实
- [ ] 4. No impersonation of the official app or exchanges / 不冒充官方应用或交易所
- [ ] 5. No obfuscation / 无混淆
- [ ] 6. High-risk permissions (`secrets:*`, `net:*`, `write:rules`, `route:hook`, `read:accounts.labels`): two reviewers approved / 高风险权限：两位审核者已批准
- [ ] 7. Update: the full source diff since the last listed commit was read / 更新：已阅读完整源码差异
- [ ] 8. Licence file matches plugin.toml / 许可证一致

Only the owner merges. / 仅所有者合并。
