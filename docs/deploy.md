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

## Encrypted backups

The deploy script's `backup-pre-<sha7>.db` files are for rolling back a deploy and stay on the server. For copies
that survive losing the server, SealPilot makes **encrypted offsite backups**: an online snapshot of the database
(`VACUUM INTO`, safe while it runs), compressed with zstd and encrypted with [age](https://age-encryption.org) to
public keys you give it. The server only ever holds public keys, so a backup is useless to anyone who takes the
server, and only the key file on your own computer opens it.

What is in a backup: the database, with account keys, channel tokens and model keys inside it still sealed by the
master key, and a manifest (app version, schema, sha256 of the database, row counts per table, time). What is **not**
in it: **the master key**. Without the master key a restored database still works, but its stored API keys and
tokens cannot be opened. Keep your own copy of the master key (`secrets/master.key`, or the
`SEALPILOT_MASTER_KEY` variable) somewhere other than the server, for example in your password manager, once.

### Set up (5 minutes)

1. **On your own computer, not the server**, install age (`brew install age`, `apt install age`, or
   [the releases](https://github.com/FiloSottile/age/releases)) and make a key:

   ```sh
   mkdir -p ~/.config/sealpilot
   age-keygen -o ~/.config/sealpilot/backup-key.txt
   # Public key: age1...
   ```

   The file holds the private key (`AGE-SECRET-KEY-1...`): keep it, and a second copy offline, and never put it on
   the server. The line `Public key: age1...` is the only thing the server gets. Post-quantum keys
   (`age-keygen -pq`, `age1pq1...`) work too; use one kind for all keys.
2. In SealPilot open **Plugins → Backups → Settings**, paste the public key (one per line; every key listed can open
   the backups, so a second key for a second person or an offline copy is fine), and press **Save**. A private key
   pasted by mistake is refused and not stored.
3. Press **Back up now**. The card shows the time, size and destination of the last success, and the next run.
4. Turn on **Daily backup** and pick the hour (in the time zone of your rules). It is off until you turn it on.
5. Optional, GitHub: create a **private** repository with one commit (a README), then a
   [fine-grained token](https://github.com/settings/personal-access-tokens/new) with access to that repository
   only and **Contents: Read and write**. Enter `owner/name` and the token on the card and save. The token is sealed
   with the master key like every other secret, is write-only in the UI, and is never logged or written to the
   audit trail. Each backup and its manifest become assets of one release (tag `sealpilot-backups` unless you name
   another), pruned by the same rule as the local folder.

The same is possible from a shell on the server: `sealpilot backup` uses the card's keys
(`--recipient age1...` instead, repeatable; `--no-github` to skip GitHub). Like the other subcommands it reads
`SEALPILOT_DATA_DIR` and the master key from the same environment as the server.

### Where backups go

| Destination | How | Kept |
| --- | --- | --- |
| Local folder | always: `SEALPILOT_BACKUP_DIR`, default `<data dir>/backups` (mode 700, files 600) | 7 daily, 4 weekly, 6 monthly, plus the newest |
| GitHub release | optional, above | the same |
| Your computer | pull mode, below | the newest 30 copies (`PULL_KEEP`) |

Files are named `sealpilot-<UTC yyyymmddThhmmssZ>.sp-backup.age`, each with `<file>.json` beside it (size and sha256
of the encrypted file, version, schema; nothing secret). Retention counts calendar days, ISO weeks and months in UTC:
the newest backup of each of the last 7 days that have one, of each of the last 4 weeks, and of each of the last
6 months. Other files in the folder are never touched.

A failed run (disk full, GitHub refusing the token, no key set) alerts once on your notification channels, in the
alert language, and shows the reason on the card; no further alerts until a run succeeds.

### Pull mode

`scripts/pull-backup.sh` runs on **your** computer and copies the newest encrypted file (and its manifest) over ssh,
checks its size and sha256, and keeps the newest 30 copies. It needs only `ssh`, `bash` (3.2 is fine) and
`sha256sum` or `shasum`.

```sh
scripts/pull-backup.sh my-server                                  # default remote folder /var/lib/sealpilot/data/backups
scripts/pull-backup.sh my-server /srv/sealpilot/data/backups ~/sealpilot-backups
# daily, from cron on your computer:
15 6 * * *  /path/to/sealpilot/scripts/pull-backup.sh my-server >>"$HOME/sealpilot-backups/pull.log" 2>&1
```

`my-server` is anything `ssh` accepts (`user@host` or a `~/.ssh/config` alias). With Docker, the remote folder is
the host path of the `/app/data` volume plus `/backups`.

### Restore

```sh
# 1. Check a backup without touching anything (decrypts into a temp folder):
sealpilot restore --verify-only --from sealpilot-20261220T030000Z.sp-backup.age \
  --identity ~/.config/sealpilot/backup-key.txt

# 2. Restore on the server: copy the backup and your key file over for this step only, then
systemctl stop sealpilot
SEALPILOT_DATA_DIR=/var/lib/sealpilot/data sealpilot restore --force \
  --from /tmp/sealpilot-20261220T030000Z.sp-backup.age --identity /tmp/backup-key.txt
shred -u /tmp/backup-key.txt          # the private key does not stay on the server
systemctl start sealpilot
```

To keep the private key off the server even for a moment, restore on your own computer instead (same SealPilot
version, `SEALPILOT_DATA_DIR` pointing at an empty folder), then copy the resulting `sealpilot.db` into the stopped
server's data folder.

Restore checks, in order: the file's size and sha256 against `<file>.json` (when it is beside the file), age's
authentication (any changed byte fails), the database's sha256 against the manifest, `PRAGMA integrity_check`, and
the row count of every table against the manifest. Only then does it touch the data folder. It refuses to replace an
existing database without `--force`; with it, the old database is kept as `sealpilot.db.pre-restore-<time>`. Then it
runs the app and kernel migrations, so a backup from an older version comes up to date; a backup from a newer
version is refused. Start the server with the **same master key** as when the backup was made.

Without SealPilot at hand, a backup still opens with stock tools:
`age -d -i backup-key.txt FILE | zstd -d | tar x` gives `manifest.json` and `sealpilot.db`.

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
