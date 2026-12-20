# Deploying SealPilot

Production is a single VPS (ssh alias `trademon`, root). The app is one Linux x86_64 binary
with the web UI embedded, run by the systemd unit `sealpilot`.

| What | Where |
| --- | --- |
| binary | `/opt/sealpilot/sealpilot` (previous one: `sealpilot.prev`) |
| deployed commit marker | `/opt/sealpilot/DEPLOYED` (previous: `DEPLOYED.prev`) |
| database | `/var/lib/sealpilot/data/sealpilot.db` |
| DB backups | `/var/lib/sealpilot/data/backup-pre-<sha7>.db` (newest 5 kept) |
| health | `http://127.0.0.1:8080/api/session` returns 200 |

## One-command deploy

```sh
scripts/deploy.sh                 # deploy main
scripts/deploy.sh v0.3.0          # deploy a tag or branch
scripts/deploy.sh --dry-run main  # show what would happen and the server's state; change nothing
scripts/deploy.sh --rollback      # switch back to sealpilot.prev
scripts/deploy.sh --rollback backup-pre-1a2b3c4.db   # ...and restore that DB backup
```

Run it from any machine where `gh` is logged in with access to `beyond009/sealpilot` and
`ssh trademon` works. It needs `bash`, `gh` and `curl` locally, and `python3`, `curl` and
`flock` on the server (no sqlite3 CLI needed).

### What it does

1. **Build.** Resolves the ref to a commit SHA. If a successful `release.yml` run for that SHA
   still has its artifact, it is reused; if one is in progress, it waits for that one;
   otherwise it triggers `release.yml` on the ref (a branch or tag: `workflow_dispatch`
   cannot take a bare SHA). It polls every 15 s and retries the GitHub API calls, which
   sometimes time out.
2. **Download on the server.** It asks GitHub for the artifact's short-lived signed redirect
   URL. The token is sent to `curl` on stdin, never on the command line, and is never sent
   to the server. The URL travels to the server inside the script on ssh's stdin and is
   never printed. The server downloads the zip itself (seconds, instead of 20+ minutes for
   copying ~50 MB from a laptop), unzips it with python3 `zipfile`, and checks the binary's
   sha256 against the `sealpilot.sha256` inside the artifact. It also checks `COMMIT`
   against the expected SHA, and that the file is an x86_64 ELF. Any mismatch aborts before
   anything changes.
3. **Back up the DB** with python3 sqlite3's online backup API (safe while the app runs) to
   `backup-pre-<sha7>.db`, runs `PRAGMA quick_check` on the copy, and deletes all but the
   newest 5 `backup-pre-*.db`.
4. **Swap and restart.** The current binary becomes `sealpilot.prev` and the new one becomes
   `sealpilot`, with the `DEPLOYED` markers moved the same way. Then
   `systemctl restart sealpilot`.
5. **Health check** for up to 60 s. It passes when the unit is active, `/api/session`
   returns 200 on two checks in a row, and `journalctl -u sealpilot` has no `ERROR` line
   since the restart. On failure it prints the journal since the restart, then rolls back
   automatically: it stops the unit, moves the bad binary to `sealpilot.failed`, restores
   `sealpilot.prev`, and restores the DB backup if the schema changed (that is, migrations
   ran; it compares `user_version` and all DDL before and after). Then it starts the unit
   and health-checks again. The script exits 3.
6. **Summary**: the old and new commit, the backup path, any DB restore, and health.

A server-side `flock` stops two deploys from running at once.

### Rollback

`--rollback` swaps `sealpilot` and `sealpilot.prev`, so running it twice rolls forward
again, then restarts and health-checks. With a backup name, it first saves the current DB as
`backup-rollback-<UTC time>.db` (newest 5 kept), then restores the named backup while the
unit is stopped. List backups with:

```sh
ssh trademon 'ls -lt /var/lib/sealpilot/data/backup-*.db'
```

### Notes

- The binary has no `--version`. The deployed commit comes from `/opt/sealpilot/DEPLOYED`,
  which this script writes. On the first run the old commit shows as `unknown`.
- Artifacts expire after 30 days. A run whose artifact has expired is not reused, and a new
  build is triggered.
- Pushing a `v*` tag also publishes a GitHub Release with `sealpilot-linux-x86_64` and its
  `.sha256`.
- Environment overrides: `DEPLOY_HOST`, `DEPLOY_SSH`, `DEPLOY_REPO`, `DEPLOY_POLL`,
  `DEPLOY_HEALTH_SECS`, `DEPLOY_RUN_TIMEOUT`. `DEPLOY_REMOTE_ROOT` prefixes every server
  path and exists only for tests.

### Testing without the server

The script was tested with a fake server: `DEPLOY_SSH` pointed at a wrapper that runs the
remote script locally, with `DEPLOY_REMOTE_ROOT` set to a temp directory and stub
`systemctl`, `journalctl`, `curl` and `gh` on `PATH`. The cases covered were the happy path
(reusing a run, and triggering a new one through flaky API calls), a sha256 mismatch, a
failed health check with a migration (binary and DB rolled back), a failed health check
without a migration (DB kept), `--rollback` with and without a backup, and `--dry-run`
leaving every server file unchanged.

## External heartbeat (GitHub Actions)

SealPilot's own watchdog can tell you when monitoring stalls, but not when the whole process or server is down.
For that, `.github/workflows/heartbeat.yml` checks the server from outside every 15 minutes.

1. Make the public health endpoint reachable from the internet through your reverse proxy or tunnel:
   `GET https://<your host>/api/health`. It needs no login and returns only
   `{"ok": true, "monitor_age_s": 23, "version": "0.1.0"}`: whether monitoring is fine and how many seconds ago
   it last read an account. No accounts, counts or trade data.
2. In the GitHub repository, open **Settings → Secrets and variables → Actions → Variables** and add a
   repository variable `HEARTBEAT_URL` with the full URL, e.g. `https://sealpilot.example.com/api/health`.
   It is a variable, not a secret, and it never goes into the repository. Without it, the workflow skips
   cleanly.
3. Run it once by hand (**Actions → heartbeat → Run workflow**) to check the URL.

A run fails when the endpoint cannot be reached (three tries, 20 s apart), answers with an HTTP error, says
`"ok": false` (no account read for 5 minutes), or reports `monitor_age_s` above 600. GitHub emails the
repository owner when a scheduled run fails (check **Settings → Notifications → Actions** on your GitHub
account: "Send notifications for failed workflows only"). No secret or token is involved.

**Cron jobs pause after 60 days without repository activity.** GitHub disables scheduled workflows in a
repository that has had no commits for 60 days, and says so by email. Re-enable it from the Actions tab
(**heartbeat → Enable workflow**) or push a commit. GitHub's scheduler can also start runs a few minutes late
under load, so expect a failure email 15 to 30 minutes after an outage begins.

## Public demo (Vercel)

The demo is a static build (`npm run build:demo` in `web/`, output `web/dist-demo`). It is
deployed from a folder outside the repo that holds the `.vercel` project link.

```sh
scripts/deploy-demo.sh ~/path/to/sealpilot-demo
```

It builds the demo, replaces everything in the folder except `.vercel`, and runs
`npx -y vercel@latest deploy --prod --yes` there. The Vercel CLI must be at least version
47.2.2, so it is always run as `vercel@latest`. **Run it on the owner's Mac**, where the
Vercel CLI is logged in. To set up a new folder, run `npx -y vercel@latest link` in it once.
