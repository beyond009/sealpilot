# Going public

The repository is prepared to be published under AGPL-3.0-only (core) and Apache-2.0 (plugin SDK); see
[docs/licensing.md](../../docs/licensing.md). Nothing here runs by itself, and nothing changes visibility except the
owner, in step 3. Run the commands from a checkout of `main`, with `gh` logged in as the owner.

## Sequence

1. **Merge the preparation** (this branch) into `main` and push as usual. Check the last CI, e2e and audit runs.
2. **Last look at secrets** in the tree and history, with [gitleaks](https://github.com/gitleaks/gitleaks):
   `gitleaks git --redact .` and `gitleaks dir --redact .` (both read `.gitleaks.toml`, which allowlists the
   golden snapshots' trade ids and Kraken's documentation sample keys). At preparation time both reported no
   leaks. The history itself is kept as it is.
3. **Make the repository public**: Settings → General → Danger zone → Change visibility → Public
   (or `gh repo edit beyond009/sealpilot --visibility public --accept-visibility-change-consequences`).
4. **Apply the public-repository settings**, first as a dry run:

   ```sh
   scripts/go-public/apply-settings.sh --dry-run
   HEARTBEAT_URL='https://<your instance>/api/health' scripts/go-public/apply-settings.sh
   ```

   It sets squash/rebase-only merges, a ruleset on `main` (pull requests required, checks `web`, `rust`, `demo`,
   `dco` required, no force-push, no deletion, linear history), secret scanning with push protection, Dependabot
   alerts and security updates, private vulnerability reporting, a read-only default Actions token that cannot
   approve pull requests, SHA-pinned actions only, and approval for first-time contributors' workflows. With
   `HEARTBEAT_URL` in the environment it stores it as an Actions secret (masked; never printed). Leave
   `HEARTBEAT_URL` out to keep the current secret. Delete the old repository *variable* `HEARTBEAT_URL` if it
   exists: `gh variable delete HEARTBEAT_URL`.

   From then on every change to `main` goes through a pull request with signed-off commits (`git commit -s`),
   merged by squash or rebase. `ADMIN_BYPASS=pull_request` lets an admin merge without waiting for the checks.
5. **Check the security tab**: Security → Code scanning shows the first CodeQL run (it starts on the next push or
   pull request; `codeql.yml` skips while the repository is not public); Dependabot opens its first grouped
   pull requests on Monday.
6. **Marketplace** (`beyond009/sealpilot-plugins`), now that SealPilot is public (done 2026-12-20): follow
   `docs/go-live.md` → "After SealPilot is public" there (template copy: [market/docs/go-live.md](../../market/docs/go-live.md)):
   set `SEALPILOT_PUBLIC=true` in `.github/tools.env`, delete the read-only deploy key
   "sealpilot-plugins CI (tools.yml, read-only)" from this repository (Settings → Deploy keys) and the
   `sealpilot-read` environment there, and switch `example.stats` to the `sealpilot-plugin` git dependency.
   Making the marketplace repository itself public is a separate decision (its go-live.md, "Going public").
7. **Release 0.1.0** when ready: move the date into `CHANGELOG.md`, then `git tag -s v0.1.0 && git push origin v0.1.0`.
   `release.yml` builds the binary, its sha256 and `third-party-licenses.html` and publishes the GitHub Release.
8. **Railway template**: it now deploys from the public repository; check that the button in the README still
   works when signed out of GitHub.
