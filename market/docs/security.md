# Marketplace threat model

What the marketplace defends against and how. The plugin sandbox itself
(capabilities, fuel, memory limits, the iframe) is specified in RFC 0001
§5–§10. This document covers the supply chain between an author's repository
and an owner's SealPilot.

Assets, in order of value:

1. **What plugins can reach in an owner's SealPilot:** trades, account labels,
   notes, exchange API keys (through `secrets:*`), the ability to send data out
   (`net:*`) and to change rules.
2. **The marketplace signing key.** Whoever holds it decides what every
   SealPilot installs as "reviewed".
3. **The published index and revocation list.** They decide which versions
   look current and which are disabled.

Trust anchors: the minisign public key built into SealPilot (and in
`keys/marketplace.pub`); GitHub's OIDC/Sigstore build provenance; the owner's
GitHub account.

## 1. Malicious author

*An author submits a plugin that steals data, misuses the owner's exchange
keys, or misleads the owner.*

| attack | mitigation |
|---|---|
| Request more than the function needs, then exfiltrate | Every permission is shown at install, and the kernel enforces it (RFC §5). The report comment puts the permission table and risk labels in front of reviewers. Checklist items 1–2. High-risk permissions need two approvals, enforced by the `marketplace/review-gate` status. |
| Send data to a host it declared for something else | `net:` is per host, there is no wildcard for third parties, and the host is shown at install. Reviewers check every host (item 2). The static privacy pre-check flags URLs in the component that are not declared. The privacy probe (step 9) seeds canary labels and secrets and watches all egress *(placeholder until the harness is linked; see Gaps)*. |
| Read other plugins' or the kernel's data with SQL | Migrations may only create or alter `p_<id>__*` tables. No triggers, virtual tables, ATTACH, PRAGMA or `load_extension`. This is checked in CI by `sp-plugin lint` and enforced again by the kernel's guard at install. Ids may not contain `--`, so no plugin's prefix contains another's. Exact prefix collisions are refused (`entry lint --plugins-dir`). |
| Escape the WASM sandbox, or exhaust the host | Only `sealpilot:plugin` imports of the declared world are allowed. There is no WASI, and threads, shared memory, multi-memory and memory64 are refused (`sp-plugin inspect`). The runtime has fuel, memory and time limits (RFC §7). The hostile suite (step 8) runs loops, memory bombs and over-reaching calls *(placeholder; see Gaps)*. |
| Run code in the browser | Third-party UI runs in a sandboxed, cross-origin iframe (RFC §8). Bundles are scanned for `eval`, `new Function`, string timers, remote scripts, `document.cookie` and frame escapes. Obfuscation markers are warnings for reviewers. |
| Ship different code from what was reviewed | The entry pins a full commit SHA, not a branch or tag. CI builds that commit, twice, with the toolchain in `rust-toolchain.toml` and the `Cargo.lock`. The packages must be byte-identical, so the binary follows from the reviewed source. Release builds the same commit again from `main`'s workflow. |
| Hide behaviour in dependencies or build scripts | Builds run in a container with **no network**, no capabilities and no token. Dependencies are downloaded first, with `--locked`. `cargo-deny` (sources: crates.io only, no git dependencies; licences; bans) and `cargo-audit` (RustSec) run on the lockfile. `npm ci --ignore-scripts` runs, then the client build runs without network. Reviewers still read the source (item 5). |
| Attack the CI runner through the build | A `rust-toolchain.toml` with `path` is refused, because rustup would run a binary from the repository. Static lint runs before anything is built. Plugin code only runs inside containers. `check.yml` uses `pull_request`, so it has a read-only token and no secrets. |
| Impersonate SealPilot, an official plugin or an exchange | The reserved id prefixes (`sealpilot.` `exchange.` `llm.` `notify.` `rules.` `ai.` `journal.` `kernel.`) are refused. Names that claim "official"/"官方" or exchange branding are flagged by lint and by reviewers (item 4). Third-party plugins cannot emit kernel events or join the `llm.request` chain. |
| Squat an id or confuse users with a near-identical one | Ids are first come, first served under the author's namespace. Reviewers reject confusable names. The index carries the repository URL, which is shown at install. |
| Change the plugin's behaviour after review via its server | `net:` hosts are visible, and remote code cannot run (no eval, no remote scripts, no dynamic WASM). A server can still change the *data* it returns. Reviewers weigh this for plugins whose function depends on a remote service. |

## 2. Account takeover after listing

*An attacker gains control of a listed author's GitHub account or repository.*

- Nothing an author does in **their own repository** reaches users. The
  marketplace only builds commits pinned in this repository, and pushing to
  the author's repo, moving tags or force-pushing changes nothing.
- A **new version** needs a PR here, which goes through the full checks, a
  human review of the source diff since the last listed commit (checklist
  item 7), and a merge by the owner. Widened permissions are labelled, and
  installed users must consent again.
- If the account is used to **delete or rewrite history**, the next build of
  that entry fails because the pinned commit is gone. Released `.spx` files
  stay as they are on this repository's Releases.
- **Response:** revoke the affected versions (`revoke.yml`). SealPilot
  disables them at its next update check and tells the owner. Then delist the
  entry by PR.

## 3. Compromise of this repository or its CI

*An attacker tries to get unreviewed code signed: through a pull request,
a compromised maintainer, a poisoned dependency of the workflows, or a
malicious action.*

| attack | mitigation |
|---|---|
| Malicious PR edits a workflow to exfiltrate secrets | `check.yml` is `pull_request` with `permissions: {}` per workflow and `contents: read` per job, and no secrets exist outside the `marketplace-signing`, `marketplace-publish` and `sealpilot-read` environments, which only `main` can use. Entry PRs that touch anything but `plugins/<id>.toml` fail unless a maintainer adds the `maintenance` label. |
| Abuse privileged workflows that see PR content | `pr-report.yml` (`workflow_run`) never checks out or executes PR code. It takes only an integer PR number from artifacts and verifies the PR's head SHA. It reads entries through the API and parses them with sp-plugin built from the pinned revision. Untrusted values are passed through `env`, never interpolated into scripts. |
| Tamper with check results | Release does not trust check results: it rebuilds and re-runs every check from `main`'s workflow. |
| Get a PR merged without review | Branch protection on `main`: require PRs, require the `marketplace/check` and `marketplace/review-gate` statuses, require code-owner review, dismiss stale approvals on push, restrict pushes to the owner, include administrators, and no force-push; only the publish deploy key may bypass, to commit the signed index. CODEOWNERS covers `.github/`, `keys/`, `deny.toml` and the published files. **Not in force while the repository is private on the Free plan** (no branch protection there): only the owner has write access until it goes public (go-live.md). |
| Compromised third-party action | All actions are first-party (`actions/*`) and pinned by full commit SHA. The tools (sp-plugin, cargo-deny, cargo-audit) are built by `tools.yml` from pinned revisions in `.github/tools.env`, published as an immutable release asset, and checked against the pinned `SP_TOOLS_SHA256` by every job that uses them. Container images are pinned by digest. Dependabot or a manual bump changes the SHA in a reviewed PR. |
| Cache poisoning | Caches are written only by workflows on `main` or in PR scope (GitHub isolates PR caches from `main`). The signing job uses no cache: it takes tools built in the same run. |
| Swap a package between build and sign | The sign job verifies each package's Sigstore provenance (`gh attestation verify --signer-workflow …/release.yml --source-ref refs/heads/main`) before signing it, and re-lints it. Provenance needs `MARKETPLACE_ATTEST=true`, which needs a public repository on the Free plan; until then the package comes from an artifact of the same run, on `main`. |
| Publish a truncated index (drop plugins, roll back versions) | The sign job reads the published `index.json` from `main` and verifies its signature, and the new index is built on top of it. Released versions are immutable: the same id and version with another hash is an error, and tags that already exist fail. A missing index fails unless `MARKETPLACE_BOOTSTRAP` is set. Clients should refuse an index whose `generated_at` is older than the one they hold. |
| Concurrent release and revoke race | Both use the `marketplace-publish` concurrency group. |

## 4. Theft or misuse of the signing key

*An attacker obtains the marketplace secret key, or gets CI to sign something.*

- The key exists only as the `MARKETPLACE_SIGNING_KEY` secret of the
  `marketplace-signing` environment. It is available only to jobs on `main`
  (deployment branch rule), after a **required reviewer (the owner)
  approves** the run (required reviewers need a public repository or a paid
  plan; not in force yet), and only as an environment variable of the steps that
  sign. Those steps run sp-plugin built in the same run, and nothing from a
  plugin executes in that job.
- An approval shows the triggering commit. The owner approves only runs whose
  commit is a merge they made.
- The secret key is never stored in the repository. It was generated in a
  private temporary directory and shredded after being stored as the
  environment secret, which is now the only copy (a lost key means rotation). Only `keys/marketplace.pub` is committed.
- **Defence in depth on clients:** SealPilot checks the minisign signature *and*
  the `sha256` of the index entry, and can verify the Sigstore provenance
  (`attestation_url`), which ties the file to `release.yml` on `main` of this
  repository. A stolen key alone cannot produce that provenance.
- **If the key is stolen:**
  1. remove the secret;
  2. generate a new pair offline;
  3. ship a SealPilot release that trusts only the new key;
  4. re-sign the current packages, index and revocation list with the new key;
  5. publish a revocation list, signed by the new key, covering anything the
     attacker may have signed;
  6. announce it.

  Because the key is pinned in the app, key rotation requires an app update.
  This is the cost of not trusting a server.

## 5. Out of scope

- A malicious **official** plugin or kernel: that is SealPilot's own release
  process.
- An owner who installs an unsigned file in developer mode, after the warning.
- Bugs in wasmtime or the browser sandbox. These are mitigated by updates and
  by the hostile suite, not by review.
- GitHub itself being malicious.

## Gaps (known, tracked)

- The **hostile suite** and the **privacy probe** (steps 8 and 9) run the
  package on the real WASM host (`sealpilot_wasm_host::harness`) with the
  manifest's grants and production limits. They are black-box: a plugin that
  misbehaves only on inputs the suite does not try is not caught by them, only
  by review and by the kernel's run-time checks. The privacy probe watches
  `http.fetch`, `llm.complete`, `notify.send` and `events.emit` for planted
  account labels and secrets; it cannot see a secret the plugin encodes
  (hashing, encryption) before sending it.
- The static privacy pre-check only finds literal URLs. A plugin can build
  hostnames at run time; the kernel still refuses undeclared hosts.
- Reproducibility covers the WASM component and the client bundle within one
  CI environment (two clean trees). It is not yet checked across machines.
  `sp-plugin reproduce` exists for anyone who wants to check.
