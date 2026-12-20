# Self-hosting and deploying SealPilot

SealPilot is one Linux binary (x86_64 or aarch64) with the web UI embedded. This guide runs it on a server of your own under
systemd, upgrades it with one command, and keeps backups you can restore. [Docker](#docker) has its own section
below and Railway its own page ([railway.md](railway.md)); the backup, restore and heartbeat sections apply to them
too. The short version of each is in the [README](../README.md#quick-start).

Throughout, `your-server` stands for anything `ssh` accepts (`user@host` or an alias in `~/.ssh/config`) and
`sealpilot.example.com` for your own domain.

| What | Where (defaults) |
| --- | --- |
| binary | `/opt/sealpilot/sealpilot` (previous one: `sealpilot.prev`) |
| deployed commit marker | `/opt/sealpilot/DEPLOYED` (previous: `DEPLOYED.prev`) |
| data directory | `/var/lib/sealpilot/data` (database `sealpilot.db`, installed plugins, backups) |
| master key | `/var/lib/sealpilot/secrets/master.key`, or the `SEALPILOT_MASTER_KEY` variable |
| pre-deploy DB backups | `/var/lib/sealpilot/data/backup-pre-<sha7>.db` (newest 5 kept) |
| systemd unit | `sealpilot` |
| health | `http://127.0.0.1:8080/api/session` returns 200 |

Every path, the unit name and the health URL can be changed (see [Environment](#environment)).

## 1. First install

Pick a server in a region your exchanges serve (Binance answers HTTP 451 to US addresses). The server needs
`curl`, `python3` and `flock` (util-linux) for the deploy script; nothing else.

```sh
# on your-server, as root
useradd --system --home /var/lib/sealpilot --shell /usr/sbin/nologin sealpilot
install -d -o sealpilot -g sealpilot -m 700 /var/lib/sealpilot /var/lib/sealpilot/data /var/lib/sealpilot/secrets
install -d -m 755 /opt/sealpilot

# download a release for this server's CPU and check it (replace v0.1.1 with the release you want;
# aarch64 binaries exist from the first release after v0.1.1)
cd /opt/sealpilot
asset=sealpilot-linux-$(uname -m)   # sealpilot-linux-x86_64 or sealpilot-linux-aarch64
base=https://github.com/beyond009/sealpilot/releases/download/v0.1.1
curl -fLO "$base/$asset" -fLO "$base/$asset.sha256"
sha256sum -c "$asset.sha256"
install -m 755 "$asset" sealpilot && rm "$asset" "$asset.sha256"
```

The systemd unit, `/etc/systemd/system/sealpilot.service`:

```ini
[Unit]
Description=SealPilot
After=network-online.target
Wants=network-online.target

[Service]
User=sealpilot
Group=sealpilot
WorkingDirectory=/var/lib/sealpilot
Environment=SEALPILOT_BIND=127.0.0.1:8080
Environment=SEALPILOT_DATA_DIR=/var/lib/sealpilot/data
Environment=SEALPILOT_MASTER_KEY_FILE=/var/lib/sealpilot/secrets/master.key
# Set to true once the UI is served over HTTPS (reverse proxy below).
Environment=SEALPILOT_SECURE_COOKIE=false
ExecStart=/opt/sealpilot/sealpilot
Restart=on-failure
RestartSec=5
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/sealpilot

[Install]
WantedBy=multi-user.target
```

```sh
systemctl daemon-reload
systemctl enable --now sealpilot
journalctl -u sealpilot | grep "setup token"    # enter it in the UI to choose the admin password
```

The first start creates the master key file (mode 600). **Copy it somewhere other than the server, once** (a
password manager is fine): without it, the stored API keys and channel tokens in the database cannot be read, even
from a backup.

### Reaching the UI (do you need a domain?)

The UI listens on `127.0.0.1:8080` only, so it cannot be reached from the internet until you choose how. A domain of
your own is **not required**:

| Way | Domain needed | HTTPS | Phone app (install, offline view, push) | Good for |
| --- | --- | --- | --- | --- |
| [ssh tunnel](#ssh-tunnel-no-domain) | no | not needed (`localhost`) | only on that computer | trying it out, desktop-only use |
| [Tailscale](#tailscale-no-domain-https) | no | yes, automatic | yes, on your own devices | private use without a domain |
| [Reverse proxy](#your-own-domain-caddy) (Caddy, nginx) | yes | yes, automatic with Caddy | yes | the usual long-term setup |
| [Cloudflare Tunnel](#cloudflare-tunnel) | yes, on Cloudflare | yes | yes | no open ports on the server |
| [Railway](railway.md) | no (`*.up.railway.app`) | yes | yes | no server of your own |

Alerts by Telegram, email and the other channels work whichever you choose: the server sends them itself.
Installing the app on a phone, the offline view and web push need HTTPS (browsers allow them only on a secure
origin; `localhost` counts as one). Whenever the UI is served over HTTPS, set `SEALPILOT_SECURE_COOKIE=true` and
restart.

#### ssh tunnel (no domain)

On your own computer:

```sh
ssh -N -L 8080:127.0.0.1:8080 your-server
```

Then open `http://localhost:8080`. Nothing is exposed on the server; the UI works while the tunnel is open. Keep
`SEALPILOT_SECURE_COOKIE=false`.

#### Tailscale (no domain, HTTPS)

[Tailscale](https://tailscale.com) puts the server and your devices on a private network. Only your own devices can
reach the UI, and Tailscale issues the HTTPS certificate:

1. Install Tailscale on the server and on your phone and computer, and sign in to the same tailnet.
2. In the Tailscale admin console, under **DNS**, enable **MagicDNS** and **HTTPS certificates**.
3. On the server: `tailscale serve --bg 8080`. It prints the address, `https://<machine>.<tailnet>.ts.net`.
4. Set `SEALPILOT_SECURE_COOKIE=true` and restart SealPilot.

The address is reachable only from devices signed in to your tailnet. Use `tailscale serve`, not `tailscale funnel`:
funnel would publish the UI to the whole internet.

#### Your own domain (Caddy)

Point a DNS record (`A`/`AAAA`) for the name at the server, open ports 80 and 443, and install
[Caddy](https://caddyserver.com), which gets and renews the certificate by itself. `/etc/caddy/Caddyfile`:

```
sealpilot.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

`systemctl reload caddy`, set `SEALPILOT_SECURE_COOKIE=true` and restart SealPilot. nginx or any other reverse proxy
works the same way: terminate HTTPS and proxy to `127.0.0.1:8080`; for nginx, turn off response buffering (`proxy_buffering off;`) so live
updates (server-sent events) arrive at once.

#### Cloudflare Tunnel

If the domain's DNS is on Cloudflare, a [named tunnel](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/)
(`cloudflared`) publishes `https://sealpilot.example.com` without opening any port on the server: route the hostname
to `http://127.0.0.1:8080`, then set `SEALPILOT_SECURE_COOKIE=true`. Quick tunnels (`*.trycloudflare.com`) get a new
random address on every start, so they are not suited to everyday use.

Whatever you choose, the UI is behind its own login (admin password, rate-limited). Use a long password when it is
reachable from the internet.

## 2. Upgrades: one command

`scripts/deploy.sh` runs on your own computer and drives the server over ssh. `DEPLOY_HOST` is required; there is
no default host.

```sh
export DEPLOY_HOST=your-server
scripts/deploy.sh --release v0.2.0           # deploy a published GitHub Release (no token needed)
scripts/deploy.sh --dry-run --release v0.2.0 # show what would happen and the server's state; change nothing
scripts/deploy.sh --rollback                 # switch back to sealpilot.prev
scripts/deploy.sh --rollback backup-pre-1a2b3c4.db   # ...and restore that DB backup
```

It needs `bash`, `git` and `ssh` locally, and `python3`, `curl` and `flock` on the server (no sqlite3 CLI). The ssh
user must be able to write the binary directory, read and write the data directory and run `systemctl`, so root or
an equivalent sudo setup.

**From a fork or an unreleased commit.** Without `--release`, the script deploys a build of `release.yml` from your
own repository instead: set `DEPLOY_REPO=you/sealpilot` and run `scripts/deploy.sh main` (or any branch or tag). This
mode also needs `gh`, logged in with access to that repository.

### What it does

1. **Find the build.** It first asks the server for `uname -m` and picks `sealpilot-linux-x86_64` or
   `sealpilot-linux-aarch64` (`arm64` counts as aarch64; anything else stops here). With `--release`, it resolves
   the tag to a commit and uses that release asset and its `.sha256`, both public. Otherwise it resolves the ref to a commit; if a
   successful `release.yml` run for that commit still has its artifact, it is reused; if one is in progress, it
   waits for it; otherwise it triggers `release.yml` on the ref (`workflow_dispatch` takes a branch or tag, not a
   bare SHA). It polls every 15 s and retries the GitHub API calls, which sometimes time out.
2. **Download on the server.** The server downloads the binary itself (seconds, instead of copying ~50 MB from a
   laptop). For an artifact, the script asks GitHub for its short-lived signed URL: the token goes to `curl` on
   stdin, never on the command line, and never to the server; the URL travels inside the script on ssh's stdin and
   is never printed. The server checks the binary's sha256, that it is an ELF for the server's architecture, and (for artifacts) the
   `COMMIT` file against the expected commit. Any mismatch aborts before anything changes.
3. **Back up the DB** with python3 sqlite3's online backup API (safe while the app runs) to
   `backup-pre-<sha7>.db`, runs `PRAGMA quick_check` on the copy, and deletes all but the newest 5
   `backup-pre-*.db`.
4. **Swap and restart.** The current binary becomes `sealpilot.prev` and the new one `sealpilot`, with the
   `DEPLOYED` markers moved the same way. Then `systemctl restart sealpilot`.
5. **Health check** for up to 60 s. It passes when the unit is active, the health URL returns 200 on two checks in a
   row, and `journalctl -u sealpilot` has no `ERROR` line since the restart. On failure it prints the journal since
   the restart, then rolls back automatically: it stops the unit, moves the bad binary to `sealpilot.failed`,
   restores `sealpilot.prev`, and restores the DB backup if the schema changed (migrations ran; it compares
   `user_version` and all DDL before and after). Then it starts the unit, health-checks again and exits 3.
6. **Summary**: the old and new commit, the backup path, any DB restore, and health.

A server-side `flock` stops two deploys from running at once.

### Rollback

`--rollback` swaps `sealpilot` and `sealpilot.prev`, so running it twice rolls forward again, then restarts and
health-checks. With a backup name, it first saves the current DB as `backup-rollback-<UTC time>.db` (newest 5
kept), then restores the named backup while the unit is stopped. List backups with:

```sh
ssh your-server 'ls -lt /var/lib/sealpilot/data/backup-*.db'
```

### Environment

| Variable | Default | |
| --- | --- | --- |
| `DEPLOY_HOST` | none (required) | ssh host of the server |
| `DEPLOY_REPO` | `beyond009/sealpilot` | GitHub repository of releases or `release.yml` runs (your fork) |
| `DEPLOY_SERVICE` | `sealpilot` | systemd unit |
| `DEPLOY_BIN_DIR` | `/opt/sealpilot` | binary directory |
| `DEPLOY_DATA_DIR` | `/var/lib/sealpilot/data` | data directory (`SEALPILOT_DATA_DIR` of the unit) |
| `DEPLOY_HEALTH_URL` | `http://127.0.0.1:8080/api/session` | checked from the server after a restart |
| `DEPLOY_KEEP` | `5` | pre-deploy and pre-rollback DB backups kept |
| `DEPLOY_HEALTH_SECS` | `60` | health-check window |
| `DEPLOY_POLL`, `DEPLOY_RUN_TIMEOUT` | `15`, `2700` | polling of `release.yml` runs |
| `DEPLOY_SSH` | `ssh` | ssh command; tests point it at a stub |
| `DEPLOY_REMOTE_ROOT` | empty | prefixes every server path; tests only |

### Notes

- The binary has no `--version`. The deployed commit comes from `DEPLOYED`, which this script writes. On the first
  run the old commit shows as `unknown`.
- `release.yml` artifacts expire after 30 days; an expired one is not reused and a new build is triggered. Pushing a
  `v*` tag publishes a GitHub Release with `sealpilot-linux-x86_64` and `sealpilot-linux-aarch64` (each built on a
  native runner) and their `.sha256`. Releases up to v0.1.1 have the x86_64 binary only.
- Without the script, an upgrade by hand is the download step of the first install, `systemctl stop sealpilot`,
  a copy of `sealpilot.db`, the swap and `systemctl start sealpilot`.

### Testing without a server

`scripts/test-deploy/run.sh` does this: `DEPLOY_SSH` points at a wrapper that runs the remote script locally
(`shift; exec "$@"`), `DEPLOY_REMOTE_ROOT` is a temp directory, and stub `systemctl`, `journalctl`, `curl`,
`uname`, `gh` and `git` are on `PATH`. It covers releases and artifacts on x86_64 and aarch64 servers (including an
asset of the wrong architecture, a missing asset and an unsupported CPU), reusing a run, triggering a new one
through flaky API calls, a sha256 mismatch, a failed health check with and without a migration, `--rollback` with
and without a backup, and `--dry-run` leaving every server file unchanged. CI runs it on every pull request.

## Docker

The repository's `docker-compose.yml` builds the image from source and runs it:

```sh
git clone https://github.com/beyond009/sealpilot.git && cd sealpilot
docker compose up -d --build
docker compose logs sealpilot | grep "setup token"
```

Open `http://127.0.0.1:8080`, enter the setup token from the log and choose the admin password.

- The port is published on `127.0.0.1` only; reach it any of the ways in
  [Reaching the UI](#reaching-the-ui-do-you-need-a-domain) (no domain needed), and set
  `SEALPILOT_SECURE_COOKIE=true` when it is served over HTTPS.
- `data/` holds the database; `secrets/master.key` encrypts the stored API keys and channel tokens.
  **Back up both, separately.**
- `docker-compose.yml` sets `TZ`; change it to your own time zone.
- The container starts as root only to give `data/` and `secrets/` to its `sealpilot` user (uid 10001), then runs
  the server as that user. Run commands in it as that user too:
  `docker compose exec -u sealpilot sealpilot sealpilot backup`.
- Upgrade: `git pull && docker compose up -d --build`. On SIGTERM the server finishes requests in flight, stops its
  plugins and closes the database.

**Prebuilt image.** Each release tag also publishes a multi-arch image (linux/amd64 and linux/arm64) to
`ghcr.io/beyond009/sealpilot`, tagged `X.Y.Z`, `X.Y` and `latest` ([details](railway.md#prebuilt-image)). To use
it instead of building, replace `build: .` in `docker-compose.yml` with `image: ghcr.io/beyond009/sealpilot:<version>`.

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
For that, `.github/workflows/heartbeat.yml` checks the server from outside every 15 minutes. It is meant for **your
fork** (or a private copy) of the repository, where you control the secrets; it does nothing without one.

1. Make the public health endpoint reachable from the internet through your reverse proxy or tunnel:
   `GET https://sealpilot.example.com/api/health`. It needs no login and returns only
   `{"ok": true, "monitor_age_s": 23, "version": "0.1.0"}`: whether monitoring is fine and how many seconds ago
   it last read an account. No accounts, counts or trade data.
2. In your repository open **Settings → Secrets and variables → Actions → Secrets** and add a repository
   **secret** `HEARTBEAT_URL` with the full URL (or `gh secret set HEARTBEAT_URL`). It must be a secret, not a
   variable: Actions logs of a public repository are public, variables are printed in them, and secrets are
   masked. The workflow never echoes the URL, and without the secret it skips cleanly. Secrets are not given to
   workflows started from forks' pull requests, and this workflow only runs on its schedule or by hand.
3. Run it once by hand (**Actions → heartbeat → Run workflow**) to check the URL.

A run fails when the endpoint cannot be reached (three tries, 20 s apart), answers with an HTTP error, says
`"ok": false` (no account read for 5 minutes), or reports `monitor_age_s` above 600. GitHub emails you when a
scheduled run fails (check **Settings → Notifications → Actions** on your GitHub account: "Send notifications for
failed workflows only").

**Cron jobs pause after 60 days without repository activity.** GitHub disables scheduled workflows in a
repository that has had no commits for 60 days, and says so by email. Re-enable it from the Actions tab
(**heartbeat → Enable workflow**) or push a commit. GitHub's scheduler can also start runs a few minutes late
under load, so expect a failure email 15 to 30 minutes after an outage begins.

## Public demo (Vercel)

The demo is a static build with sample data (`npm run build:demo` in `web/`, output `web/dist-demo`); the
project's own copy runs at [app.sealpilot.org](https://app.sealpilot.org). To host one, keep a folder outside the
repository that holds the `.vercel` project link and run:

```sh
scripts/deploy-demo.sh ~/path/to/sealpilot-demo
```

It builds the demo, replaces everything in the folder except `.vercel`, and runs
`npx -y vercel@latest deploy --prod --yes` there (Vercel CLI 47.2.2 or later, hence `vercel@latest`). Run it where
the Vercel CLI is logged in; to set up a new folder, run `npx -y vercel@latest link` in it once.
