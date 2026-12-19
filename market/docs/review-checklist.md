# Review checklist / 审核清单

Every entry PR is reviewed against this list (RFC 0001 §12). CI does the
mechanical checks; reviewers judge what a machine cannot. Tick each item in the
PR description. 每个条目 PR 都按此清单审核；CI 负责机械检查，审核者判断机器判断不了的部分。

## Before you start

- The `check` run is green, and the **Marketplace report** comment is present.
- Read the permission table in that comment. It is recomputed in a trusted
  workflow; do not rely on permission summaries written by the author.
- Download the `package-*` artifact if you want to look inside the `.spx`
  (`unzip -l`, `sp-plugin inspect`, `sp-plugin lint`).

## The checklist

1. **Permissions match the function.** Each permission is needed by what the
   description says the plugin does. A heatmap needs `read:trades`, not
   `read:notes`; a notifier needs `net:` for its one service, not
   `read:trades`. Ask for removal of anything unexplained.
   权限与功能相符：每项权限都能由描述的功能解释。
2. **Network hosts are justified.** Every `net:<host>` is a service the plugin
   names in its README, operated by whom it claims, over https. No paste
   sites, URL shorteners, generic tunnels or analytics endpoints. Hosts that
   accept arbitrary uploads need a strong reason.
   网络主机有正当理由：每个 `net:` 主机都是 README 中说明的服务。
3. **The description is honest.** Name, description and README describe what
   the code does, no more and no less. Skim the source for behaviour that is
   not described (data sent elsewhere, hidden settings, time bombs).
   描述真实：名称、描述、README 与代码行为一致。
4. **No impersonation.** It does not pose as SealPilot, as an official plugin,
   or as an exchange or its staff (names, logos, wording such as "official",
   "verified", "官方"). Plugins *for* an exchange say so plainly.
   不冒充：不冒充 SealPilot、官方插件或交易所。
5. **No obfuscation.** Source is readable; no packed or encoded payloads,
   minified code committed as source, vendored binaries, or build steps that
   download code. The client bundle is built from source in CI.
   无混淆：源码可读，无打包/编码的载荷、提交的二进制或下载代码的构建步骤。
6. **High-risk permissions need two reviewers.** If the report says
   *high-risk permissions added or widened* (`secrets:*`, `net:*`,
   `write:rules`, `route:hook`, `read:accounts.labels`), two reviewers with
   write access approve the current commit; the `marketplace/review-gate`
   status enforces it. 高风险权限需两位审核者批准。
7. **Updates.** For a new version, read the diff between the two pinned
   commits, not just the permission table. Widened permissions mean full
   review, and installed users re-consent.
   更新：审阅两次固定提交之间的完整差异；权限扩大需完整审核并重新授权。
8. **Licence.** The repository's licence file matches `license` in plugin.toml.

## Outcomes

- **Approve** when every item holds.
- **Request changes** with the item number(s).
- **Close** for malicious intent; consider reporting the account to the forge,
  and revoke any earlier versions (`revoke.yml`).

Only the owner merges. A merge starts `release.yml`, which rebuilds,
re-checks and waits for the owner's approval before signing.

## Review times / 审核时间

We aim for a first review within 7 days; high-risk permissions and large
updates take longer. There is no paid or expedited review.
