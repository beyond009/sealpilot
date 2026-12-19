# Going live

The marketplace is built but not running. This is everything the SealPilot maintainer has to do, in order, to
turn this template into the public `sealpilot-plugins` repository and make SealPilot use it. Nothing here can be
done by a pull request from someone else: each step needs admin rights on one of the two repositories, or the
signing key.

Names used below (change them consistently if yours differ):

| name | value |
| --- | --- |
| SealPilot repository | `beyond009/sealpilot` |
| marketplace repository | `beyond009/sealpilot-plugins` |
| index URL (GitHub Pages) | `https://beyond009.github.io/sealpilot-plugins/` |

## 1. Create the repository

- [ ] Create `beyond009/sealpilot-plugins`, **public**, with no template files.
- [ ] Copy the contents of `market/` from the SealPilot repository into its root (including `.github/`), and
      push to `main`.
- [ ] Settings → General: allow only squash or merge commits as you prefer; turn off wikis and projects.
- [ ] Settings → Code security: turn on private vulnerability reporting, Dependabot alerts and secret scanning
      (`docs/security.md` and the README point reporters there).
- [ ] Create the labels the workflows set: `maintenance` (lets a maintainer PR touch files other than
      `plugins/<id>.toml`), `risk:high`, `permissions:widened`.
- [ ] Create the reviewers team `beyond009/marketplace-reviewers` (needs an organisation), or replace it in
      `.github/CODEOWNERS` with the reviewers' handles. Then remove the `TODO(owner)` line there.
- [ ] Delete `plugins/acme.stats.toml` (a sample entry pointing at a repository that does not exist), or replace
      it with a real first listing.

## 2. Generate the marketplace key

On an offline machine with `sp-plugin` installed (`cargo install --path crates/sp-plugin` from a SealPilot
checkout):

- [ ] `sp-plugin keygen -o marketplace` → `marketplace.key` (secret) and `marketplace.pub` (public).
- [ ] Back up `marketplace.key` offline (two copies, separate places). It is not encrypted: treat the file itself
      as the secret.
- [ ] Note the key id `keygen` prints; it appears in every signature and in the app's Market tab.

## 3. Store the private key in a protected environment

In the marketplace repository, Settings → Environments:

- [ ] Create the environment **`marketplace-signing`**:
  - required reviewers: you (the maintainer who approves each signing run), with "prevent self-review" off only if
    you are the sole maintainer;
  - deployment branches: **`main` only** (selected branches rule);
  - environment secret **`MARKETPLACE_SIGNING_KEY`** = the full contents of `marketplace.key`.
- [ ] Create or edit the environment **`github-pages`**: deployment branches `main` only.
- [ ] Make sure no repository- or organisation-level secret holds the key: only the environment.
- [ ] Delete the local `marketplace.key` once the backups are verified.

## 4. Commit the public key

- [ ] Marketplace repository: add `marketplace.pub` as **`keys/marketplace.pub`** (next to `keys/README.md`).
      The workflows verify the published index, the revocation list and every package against it.
- [ ] SealPilot repository: replace the empty **`crates/sealpilot/keys/marketplace.pub`** with the same file. The
      app compiles it in (`OFFICIAL_KEYS` in `crates/sealpilot/src/plug/install.rs`); packages it signs install as
      the `reviewed` tier. While the file is empty the app trusts no marketplace key.
- [ ] Check both copies are byte-identical: `sha256sum` on each.

## 5. Pin `SP_PLUGIN_REV`

The workflows build `sp-plugin`, the WASM host and the WIT from one SealPilot commit, and refuse to run while
`SP_PLUGIN_REV` is all zeros.

- [ ] After step 4 is merged in the SealPilot repository, take the commit: `git rev-parse origin/main`.
- [ ] Check it builds the way CI builds it:
      `cargo install --locked --git https://github.com/beyond009/sealpilot --rev <sha> --features wasm sp-plugin`,
      then `sp-plugin test <some .spx> --suite all` must exit 0.
- [ ] Set **`SP_PLUGIN_REV=<sha>`** (the full 40 characters) in `market/.github/tools.env` of the marketplace
      repository, and remove the `TODO(owner)` comment there.
- [ ] Bump it in its own pull request whenever `crates/sp-plugin`, `crates/wasm-host` or `wit/` change in a SealPilot
      release.

## 6. Branch protection on `main`

Settings → Rules (or Branches) for `main` in the marketplace repository:

- [ ] require a pull request; require review from Code Owners; dismiss stale approvals on push;
- [ ] require the status checks **`marketplace/check`** and **`marketplace/review-gate`**;
- [ ] restrict who can push to the maintainers; no bypass, administrators included; no force-push, no deletion.

## 7. Publish the first index

- [ ] Settings → Pages: source **GitHub Actions**.
- [ ] Settings → Secrets and variables → Actions → Variables:
  - **`MARKETPLACE_PAGES_URL`** = `https://beyond009.github.io/sealpilot-plugins` (no trailing slash);
  - **`MARKETPLACE_BOOTSTRAP`** = `true`, for the first release only: it lets `release.yml` publish when no
    `index.json` exists yet.
- [ ] Merge the first listing (`release.yml` runs on pushes to `main` that change `plugins/`), approve the
      `marketplace-signing` run, and check that `index.json`, `index.json.minisig`, `revoked.json`, `revoked.json.minisig` and
      `marketplace.pub` are served from the index URL.
- [ ] Verify them by hand: `sp-plugin verify index.json --pubkey marketplace.pub` (and the same for
      `revoked.json`).
- [ ] **Delete `MARKETPLACE_BOOTSTRAP`.** From now on a missing index is an error, not a fresh start.

## 8. Set the default index URL in SealPilot

Today the app has no default: the Market tab says the index is not configured until the owner enters an address
(Plugins → Market and signing keys, stored in the `plugins_index_url` setting). To point new installs at the
marketplace:

- [ ] In `crates/sealpilot/src/plug/install.rs`, add
      `pub const DEFAULT_INDEX_URL: &str = "https://beyond009.github.io/sealpilot-plugins/";` and make
      `index_url()` return it when the setting has never been set.
- [ ] Keep an explicit opt-out: clearing the field in the UI must store an "off" value that `index_url()` treats as
      no index, rather than falling back to the default. The index is still fetched only when the owner opens the
      Market tab or checks for updates.
- [ ] Update the app's test for `index_url` (`crates/sealpilot/src/tests/plugins/install.rs`), the README's
      Marketplace section ("Coming soon") and `docs/plugins/getting-started.md` §9.
- [ ] Release SealPilot with the key from step 4 and this default.

## 9. After going live

- [ ] Open a test pull request with a small plugin and walk it through: `check.yml`, the permission report,
      review, merge, the signing approval, the Release and the updated index; install it in a real SealPilot.
- [ ] Revoke it with `revoke.yml` and check that the installed copy is disabled at the next update check.
- [ ] Keep the rotation plan in [security.md](security.md) §4 at hand: a key change needs a SealPilot release.
