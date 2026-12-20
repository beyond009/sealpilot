# Going live

Where the marketplace stands, and what is left. The repository `beyond009/sealpilot-plugins` was populated from
this template on 2026-12-19 and runs. Until the marketplace repository is public, the app's Market tab says the
marketplace is not public yet. Going public is the last step below; it does not depend on any code change.

| name | value |
| --- | --- |
| SealPilot repository | `beyond009/sealpilot` |
| marketplace repository | `beyond009/sealpilot-plugins` |
| published index (root of `main`) | `https://raw.githubusercontent.com/beyond009/sealpilot-plugins/main/` |
| marketplace key id | `5E5DD20719F7F641` (`minisign -P RWRB9vcZB9JdXrbffJ9jsPIbCqXSicfKp9pgg5cxUs2rG9c7bWXgNhp3`) |
| GitHub plan | Free: branch protection, rulesets, required reviewers, attestations and secret scanning need the repository to be public |

## Done

### 1. Repository

- [x] `beyond009/sealpilot-plugins` holds this template at the root of `main`: README, CONTRIBUTING, `docs/`,
      `schema/`, `deny.toml`, `.github/` (workflows, `setup-sp-plugin`, scripts, `tools.env`, CODEOWNERS,
      `labels.json`), `keys/marketplace.pub`, an empty `plugins/`, and the signed `index.json`, `revoked.json`
      and their `.minisig` (empty at first).
- [x] Settings: squash merges only, branches deleted on merge, no wiki or projects, Dependabot alerts on.
- [x] Labels `maintenance`, `risk:high`, `permissions:widened` (`.github/labels.json`).
- [x] CODEOWNERS: `@beyond009` everywhere (a reviewers team needs an organisation); no `TODO(owner)` left.
- [x] `plugins/acme.stats.toml` (a sample pointing at a repository that does not exist) removed.
- [x] Actions: only GitHub-owned actions, pinned by full SHA (`sha_pinning_required`); the default token is
      read-only and cannot approve pull requests.

### 2. Marketplace key

- [x] Generated with `sp-plugin keygen` in a private temporary directory (umask 077). The secret key is the
      environment secret `MARKETPLACE_SIGNING_KEY` of **`marketplace-signing`**, set from the file with
      `gh secret set --env` (never printed), and the local file was deleted with `shred -u`. **That environment
      secret is the only copy**: there is no offline backup. If it is lost or exposed, rotate (below).
- [x] Public key committed, byte-identical, to `keys/marketplace.pub` of the marketplace, `market/keys/` here,
      and `crates/sealpilot/keys/marketplace.pub` (compiled in as `OFFICIAL_KEYS`).

Rotation: run `sp-plugin keygen` the same way, set the new secret on `marketplace-signing`, commit the new
`marketplace.pub` to both repositories, re-sign the published files with the new key (a `maintenance` run of
`release.yml`/`revoke.yml`, or locally with `sp-plugin index sign index.json revoked.json` and every listed
`.spx` with `sp-plugin sign`), and release SealPilot with the new key (see [security.md](security.md) §4).
Installed apps trust only the key they were built with, so keep the old key in `marketplace.pub` (one key per
line) for one release if the old one was not compromised.

### 3. Environments and secrets

Both environments allow deployments from `main` only (custom branch policy). Required reviewers need a public
repository on the Free plan, so signing runs without a manual approval until the marketplace is public.

| environment | secret | used by |
| --- | --- | --- |
| `marketplace-signing` | `MARKETPLACE_SIGNING_KEY` (minisign secret key) | `release.yml` and `revoke.yml`, job `sign` |
| `marketplace-publish` | `INDEX_DEPLOY_KEY` (SSH, write deploy key of the marketplace repository) | job `publish`: commits the signed files to `main` |

A third, `sealpilot-read` (secret `SEALPILOT_DEPLOY_KEY`, a read-only deploy key of `beyond009/sealpilot` for
`tools.yml` while SealPilot was private), was deleted with that deploy key on 2026-12-20.

Repository variables: `MARKETPLACE_ATTEST=false` (attestations need a public repository on this plan);
`MARKETPLACE_PAGES_URL` unset (a Pages site is public on this plan, so it waits for the marketplace); no
`MARKETPLACE_BOOTSTRAP` (the first index was signed at key generation).

### 4. `sp-plugin` for CI

The PR checks must not hold a credential for anything, and building `sp-plugin` with wasmtime in every PR would be
slow. So:

- `tools.yml` (run by hand on `main`) builds `sp-plugin` (`--features wasm`) from `SP_PLUGIN_REV`, plus
  `cargo-deny` and `cargo-audit`, as static x86_64 musl binaries. Only it reads SealPilot, by an anonymous https
  clone (SealPilot is public; no credential anywhere).
- It publishes `sp-tools-x86_64-linux-musl.tar.gz` as the release `SP_TOOLS_TAG` (`tools-<12 hex>`) of the
  marketplace repository; releases are immutable (a second run for the same tag fails).
- Every other workflow downloads that asset with its read-only token and checks it against `SP_TOOLS_SHA256` in
  `.github/tools.env` (`setup-sp-plugin`). Nothing builds from SealPilot during a PR.

Pinned now: `SP_PLUGIN_REV` = the `plugins` branch commit `b31e5849189a612f2132b1b23fff091b334387cd`.

Bumping: set `SP_PLUGIN_REV` and `SP_TOOLS_TAG` in a PR, merge, `gh workflow run tools.yml`, then set
`SP_TOOLS_SHA256` to the value it prints, in a second PR. Bump whenever `crates/sp-plugin`, `crates/wasm-host` or
`wit/` change in a SealPilot release.

The deploy-key path for a private SealPilot is gone: see [After SealPilot is public](#after-sealpilot-is-public).

### 5. Publishing

`release.yml` (on a push to `main` that changes `plugins/`) rebuilds, checks, signs, creates one GitHub Release per
package version, and its `publish` job commits `index.json`, `revoked.json` and their signatures to the root of
`main` with the write deploy key (`.github/scripts/publish-site.sh`). `revoke.yml` does the same for
`revoked.json`. If a `publish` job fails after signing, run `republish.yml` with that run's id: it verifies the
signed `site` artifact against the key, refuses an older index than `main`'s, and commits it. Both read the previous files from `main` through the API (`read-site.sh`) and verify them against
`keys/marketplace.pub` before building on them. A deploy key, not `github.token`, so that branch rules can later
let exactly this key push to `main` without letting every workflow do so.

Plugin sources are fetched with `.github/scripts/fetch.sh`, which adds the job's read-only token for this
repository only (so a source on a branch of this repository can be fetched even while it is not public); other repositories are
fetched anonymously.

### 6. First release

- [x] Source of the first listing: SealPilot's `plugins-examples/analyzer` (`acme.stats`) as **`example.stats`**
      on the branch `src/example.stats` of the marketplace repository, with the guest SDK vendored in `sdk/`
      (SealPilot was not public yet, so a git dependency could not be fetched by the build). Since 0.1.1 it is a
      git dependency (below).
- [x] Pull request adding `plugins/example.stats.toml`; `marketplace/check` passed; merged (admin merge, the
      bootstrap only; there is no branch protection on this plan to bypass).
- [x] `release.yml` ([run 50526453911](https://github.com/beyond009/sealpilot-plugins/actions/runs/50526453911))
      built it reproducibly, ran every check, signed it and created the release `example.stats-v0.1.0`
      (sha256 `3ce36292…1e23b3`). Its `publish` job failed (no `contents: read` to check out a non-public repository;
      fixed), so `republish.yml` ([run 50526942950](https://github.com/beyond009/sealpilot-plugins/actions/runs/50526942950))
      verified that run's signed `site` artifact and committed it to `main` with the deploy key (commit `d0217dc`).
- [x] PR checks: [`check` run 50526009312](https://github.com/beyond009/sealpilot-plugins/actions/runs/50526009312)
      (build, reproducibility, lint, inspect, cargo-deny/audit, hostile suite, privacy probe, permission diff), and
      the permission report comment from `pr-report.yml`. `marketplace/review-gate` stayed pending (the owner
      cannot approve their own PR).
- [x] Verified locally: `sp-plugin verify` of `index.json`, `revoked.json` and the `.spx` against
      `keys/marketplace.pub`; and the app's `official_marketplace_index_verifies` test, whose fixture
      (`crates/sealpilot/src/plug/testdata/marketplace/`) is the published `index.json` and
      `revoked.json` with their signatures, downloaded with an authenticated `gh api` call, verified against the
      compiled-in key.

### 7. App

- [x] `DEFAULT_INDEX_URL` = `https://raw.githubusercontent.com/beyond009/sealpilot-plugins/main/`
      (`crates/sealpilot/src/plug/install.rs`): used while the owner has not set an index URL.
- [x] Turning the market off: clearing the field stores `off`, which `index_url()` treats as no index; the default
      does not come back.
- [x] An unreachable or missing official index (404 until the marketplace repository is public) is shown in the Market tab as
      "The SealPilot plugin marketplace is not public yet" / "SealPilot 插件市场尚未公开" (`plgMarketNotPublic`),
      not as a network error. Other index URLs keep the plain fetch error.
- [x] The index is still fetched only when the owner opens the Market tab or checks for updates.

## Remaining (owner)

### Going public (the owner's decision)

Nothing below is needed before the marketplace goes public; the app already points at the right place.

1. Make `beyond009/sealpilot-plugins` public (Settings → General → Danger zone). From then on
   `raw.githubusercontent.com/.../main/index.json` is reachable and every SealPilot with this key shows the market.
   Release assets (the `.spx` files) become downloadable at the same moment.
2. Then, on the now-public repository (all free for public repositories):
   - branch protection or a ruleset on `main`: pull request required, 1 approving review from Code Owners, dismiss
     stale approvals, required status checks **`marketplace/check`** and **`marketplace/review-gate`**, no force
     push, no deletion, administrators included; add the **deploy key "index publisher"** as the only bypass actor
     (rulesets → Bypass list → Deploy keys), or the `publish` jobs cannot push the index;
   - required reviewers on `marketplace-signing` (you), so every signing run waits for approval;
   - `MARKETPLACE_ATTEST=true`, so new packages carry Sigstore build provenance (the app verifies it when present);
   - private vulnerability reporting and secret scanning with push protection (Settings → Code security);
   - optionally Pages: source "GitHub Actions" and `MARKETPLACE_PAGES_URL=https://beyond009.github.io/sealpilot-plugins`
     (a mirror; the app's default stays the raw URL).
3. ~~Once SealPilot itself is public~~: done 2026-12-20, see [After SealPilot is public](#after-sealpilot-is-public).
4. Replace or delist `example.stats` when a real first listing arrives (delete `plugins/example.stats.toml` in a PR;
   `release.yml` drops it from the index), and delete the `src/example.stats` branch afterwards.

Alternatively, without going public: GitHub Pro (or an organisation on Team) enables branch protection, rulesets
and required reviewers on a non-public repository; apply the same settings as in 2.

### After SealPilot is public

Done on 2026-12-20, the day `beyond009/sealpilot` became public (its own steps are in its
`scripts/go-public/README.md`). The marketplace repository stays private.

- [x] **Build the tools without a credential.** [PR #2](https://github.com/beyond009/sealpilot-plugins/pull/2)
      set `SEALPILOT_PUBLIC=true`; `SP_PLUGIN_REV` did not move, so `tools.yml` did not run (the bundle
      `tools-b31e5849189a` stays valid, pinned by sha256). Checked before retiring the key: an anonymous
      `git ls-remote https://github.com/beyond009/sealpilot` works, and with no credential at all cargo resolves
      `sp-plugin` from that URL at `SP_PLUGIN_REV` with `CARGO_NET_GIT_FETCH_WITH_CLI=true` (the step's exact source).
- [x] **Retire the read-only deploy key.** Deleted "sealpilot-plugins CI (tools.yml, read-only)" from
      `beyond009/sealpilot`, and here the `SEALPILOT_DEPLOY_KEY` secret and the `sealpilot-read` environment.
      [PR #3](https://github.com/beyond009/sealpilot-plugins/pull/3) dropped `environment: sealpilot-read`, the
      deploy-key step and the `SEALPILOT_PUBLIC` switch from `tools.yml` and `tools.env`.
- [x] **Switch `example.stats` to the git dependency.** On `src/example.stats` (commit `27b7098`):
      `sealpilot-plugin = { git = "https://github.com/beyond009/sealpilot", rev = "<SP_PLUGIN_REV>", version = "0.1.0" }`,
      `sdk/` deleted, version 0.1.1; `sp-plugin build . && sp-plugin lint .` clean. The `version` is required:
      `deny.toml` has `wildcards = "deny"`, and cargo-deny counts a git dependency without a version as a wildcard
      (the first check run failed on exactly that). [PR #4](https://github.com/beyond009/sealpilot-plugins/pull/4)
      bumped `plugins/example.stats.toml` (`check` [run 50586184919](https://github.com/beyond009/sealpilot-plugins/actions/runs/50586184919));
      `release.yml` [run 50588974025](https://github.com/beyond009/sealpilot-plugins/actions/runs/50588974025)
      built, signed and released `example.stats-v0.1.1` (sha256 `bc1e38dd…6fbfc4`) and published the index, which
      lists 0.1.1 and 0.1.0 and verifies against `keys/marketplace.pub`.
- [x] The scaffold (`sp-plugin new`) writes the git dependency with a version requirement
      (`version = "0.1"`), so a new plugin passes `cargo-deny` here.

### Afterwards

- [ ] Walk a test plugin from someone else through `check.yml`, the permission report, review, merge, signing, the
      release and the updated index; install it in a real SealPilot.
- [ ] Revoke it with `revoke.yml` and check that the installed copy is disabled at the next update check.
- [ ] Update the README's Marketplace section ("Coming soon") and `docs/plugins/getting-started.md` §9 when the
      marketplace is public.
- [ ] Keep the rotation plan in [security.md](security.md) §4 at hand: a key change needs a SealPilot release.
