# Railway

The **Deploy on Railway** button in the READMEs opens a Railway template (code `gHUcG5`). This page is for the people
who deploy it ([using it](#using-sealpilot-on-railway)) and for the maintainer who keeps the template
([the template](#the-template)). Facts about Railway are from its docs as of December 2026; links are given so they
can be checked again.

## Using SealPilot on Railway

### Deploy

1. Click **Deploy on Railway**. Before the first deploy, pick the region (service **Settings → Deploy → Regions**):
   **Binance refuses US addresses** (HTTP 451), and so do several other exchanges. Railway's regions are US West
   (California), US East (Virginia), EU West (Amsterdam) and Southeast Asia (Singapore); use EU West or Southeast
   Asia for Binance. Moving a service with a volume to another region later migrates the volume, with downtime
   ([regions](https://docs.railway.com/reference/deployment-regions)).
2. The first build compiles SealPilot from source and takes several minutes ([build](#build) below).
3. When the deploy is up, open **Deploy Logs**, find the line with `setup token`, open the service's domain and enter
   the token to choose the admin password.

### The master key

`SEALPILOT_MASTER_KEY` (service **Variables**) is generated when you deploy: 64 hex digits, a random 32-byte key.
It seals every exchange key, channel token and model key in the database. It is kept in Railway's variables, not on
the volume, so a copy of the volume alone opens nothing.

- **Copy it into your password manager now.** Backups (below) do not contain it. Without it a restored database
  works, but its stored keys cannot be read and have to be entered again.
- **Never change or delete it** on a running install. With a different key the server starts, but every stored key
  is unreadable.
- To move an install elsewhere (Docker, a server), set the same value as `SEALPILOT_MASTER_KEY` there.

### Exchange keys and a static outbound IP

Use **read-only** exchange keys in any case. Exchanges also let you bind a key to IP addresses. On Railway that only
works with a static outbound IP:

- **Pro plan** only: service **Settings → Networking → Enable Static IPs**, then redeploy
  ([static outbound IPs](https://docs.railway.com/reference/static-outbound-ips)). Railway shows the IPv4 addresses
  for the service's region; traffic is spread over all of them, so **add every listed address** to the key's IP
  whitelist on the exchange.
- The addresses change if you move the service to another region, and Railway says they may be shared with other
  customers: binding still stops a leaked key being used from anywhere else, but not from another Railway service.
- Without static IPs (Trial, Hobby), the outbound address changes between deploys: leave the key's IP list empty.
  SealPilot's key check reports the key as not IP-bound; that is expected here.

### Backups

Two kinds, best used together:

- **Railway volume backups** (service **Backups** tab): manual, or on a daily / weekly / monthly schedule (kept 6, 27
  and 89 days), restored in place or into a new service from the dashboard
  ([volume backups](https://docs.railway.com/volumes/backups)). They are the quickest undo, but they live in the
  same Railway account as the service.
- **SealPilot's encrypted backups** (**Plugins → Backups**): an encrypted copy of the database to a private GitHub
  repository, daily if you turn it on. Only the age key on your own computer opens it, so it is safe to keep
  anywhere and survives losing the Railway account. Set-up: [docs/deploy.md](deploy.md#encrypted-backups). A backup
  restores onto any SealPilot (Docker on your computer, a server) with the same master key.

  To restore one into the Railway service itself, the server must not be running: set the service's **Custom Start
  Command** to `docker-entrypoint sleep infinity` and redeploy; copy the backup and your age key in and run the
  restore over [`railway ssh`](https://docs.railway.com/cli/ssh)
  (`sealpilot restore --force --from <file> --identity <key file>`, then delete the key file); clear the start
  command and redeploy. The volume's files are given back to the app's user when it starts.

### Updating

- **Built from GitHub (the template's default):** Railway checks the template's repository when you open the project
  and offers new versions; you choose when to apply them
  ([template updates](https://docs.railway.com/templates/updates)). A service you ejected into your own repository
  updates when you merge upstream changes into it. Either way Railway builds the new version and switches over.
- **From the image** (if the template uses it, [below](#prebuilt-image)): the service follows its tag. With a version
  tag (`:0.2.0`) Railway stages the newer tag for you to deploy; with `:latest` it redeploys to the newest image
  ([deploying images](https://docs.railway.com/guides/services)).
- Database migrations run on start. With a volume, Railway stops the old deployment before the new one starts (a few
  seconds offline, [below](#redeploys-and-shutdown)), so two versions never share the database.
- Take a volume backup first if you want a quick way back: a newer version may change the database in ways an older
  one does not read.

### Redeploys and shutdown

A service with a volume runs one instance: Railway does not allow replicas with a volume, and "to prevent data
corruption, we prevent multiple deployments from being active and mounted to the same service", which means "a small
amount of downtime when re-deploying a service that has a volume attached"
([volumes](https://docs.railway.com/reference/volumes)). The SQLite database is therefore never open in two
containers.

On a redeploy or restart Railway sends the old container SIGTERM, and SIGKILL after
`RAILWAY_DEPLOYMENT_DRAINING_SECONDS`, which defaults to **0**
([deployment teardown](https://docs.railway.com/deployments/deployment-teardown)). SealPilot on SIGTERM stops
accepting connections, lets requests in flight finish (at most 5 s), stops its plugins, writes the WAL back into
`sealpilot.db` and closes the database (at most 3 s per step). An idle container stopped in half a second. The
template sets `RAILWAY_DEPLOYMENT_DRAINING_SECONDS=15` so this can finish. Without it nothing is corrupted (SQLite rolls back an
interrupted transaction on the next start), but a write in progress is lost.

### Health

Railway's healthcheck is `/health`: it answers `{"ok":true}` once the server is up. Railway uses it to decide when a
new deploy is live, and keeps checking afterwards, restarting a service that stops answering
([healthchecks](https://docs.railway.com/reference/healthchecks)).

`/api/health` is a different thing: the monitor's freshness (`ok` is false when accounts exist and nothing has been
read for five minutes), for an outside checker such as the
[GitHub Actions heartbeat](deploy.md#external-heartbeat-github-actions). It is not used as Railway's healthcheck,
because a stale monitor is usually an exchange or network problem that a restart does not fix: Railway would restart
the service in a loop. (It answers HTTP 200 either way, and a new install with no accounts reports `ok: true`.)

### Build

The template builds the repository's `Dockerfile`. Layers are ordered so that a new version recompiles only
SealPilot's own crates: the npm install and every Rust dependency are cached layers that change only with the lock
files. Railway caches layers between builds but does not guarantee a cache hit, so some deploys take the full time.
The image uses the `release-docker` Cargo profile (no cross-crate LTO, 16 codegen units): its last step peaks near
2 GB of memory instead of over 10 GB for the `release` profile of the downloadable binary, and is about four times
faster, for a larger binary. On an 8-core builder a cold build took about 7 minutes and a rebuild after a code change
under 2 minutes ([binary size](binary-size.md#container-builds)).

The container starts as root only to give `/app/data` (Railway mounts volumes owned by root) to the `sealpilot` user,
then runs the server as that user (`scripts/docker-entrypoint.sh`). `RAILWAY_RUN_UID` is not needed and should not be
set.

## The template

A template is created and edited in the Railway dashboard: **Workspace → Templates**. (Railway's config-as-code
files are deprecated and cannot declare volumes or variables.) Its one service is set up like this:

| Setting | Value | Why |
| --- | --- | --- |
| Source | this GitHub repository, branch `main` | Railway builds the root `Dockerfile`. |
| Watch paths | `/Dockerfile`, `/.dockerignore`, `/Cargo.toml`, `/Cargo.lock`, `/crates/**`, `/plugins/**`, `/wit/**`, `/web/**`, `/docs/custom-rules.md`, `/scripts/docker-entrypoint.sh` | The build inputs (the `.dockerignore` allowlist); a commit that changes only docs does not rebuild. |
| Volume | mount path `/app/data` | The SQLite database (`SEALPILOT_DATA_DIR=/app/data` in the image). |
| Variable `SEALPILOT_MASTER_KEY` | `${{secret(64, "abcdef0123456789")}}` | A random 32-byte key as 64 hex digits, generated per deploy and kept apart from the volume. |
| Variable `SEALPILOT_SECURE_COOKIE` | `true` | Railway serves the domain over HTTPS. |
| Variable `PORT` | `8080` | The port Railway routes the domain to and runs the healthcheck on. |
| Variable `RAILWAY_DEPLOYMENT_DRAINING_SECONDS` | `15` | Time between SIGTERM and SIGKILL for a clean shutdown (default 0). |
| Networking | generate a Railway domain, target port `8080` | The server listens on `0.0.0.0:8080` in the image. |
| Healthcheck path | `/health` | Up means the process answers; see [Health](#health). |
| `RAILWAY_RUN_UID` | not set | The image's entrypoint handles the volume's ownership; the server runs as a normal user. |

Describe `SEALPILOT_MASTER_KEY` in the template so users know to back it up and never change it.

Publish the template (or keep it unpublished: its link works either way), copy the code from its URL
(`https://railway.com/new/template/<code>`), and use it in the button links of `README.md` and `README.zh-CN.md`.

The template deploys from the public GitHub repository. A template built from a fork that is not public can only be
deployed by accounts with access to that fork.

### Prebuilt image

`.github/workflows/image.yml` builds the same Dockerfile for linux/amd64 and linux/arm64 and pushes it to GHCR as
`ghcr.io/beyond009/sealpilot`, on `v*` tags (tags `X.Y.Z`, `X.Y`, `latest`) and on manual runs (`sha-<short>` and the
branch name). A template that deploys the image instead of building from source starts in well under a minute.

To switch the template: in the template's service, change **Source** from the GitHub repository to the Docker image
`ghcr.io/beyond009/sealpilot:latest` (or a version tag), remove the watch paths, and keep every other setting above.

A new GHCR package starts private even though the repository is public. Make it public (the package's settings → Change
visibility) so any Railway account can pull it; until then Railway needs credentials:

- In the template service's settings, enter registry credentials: user name = the GitHub account, password = a
  **classic** personal access token with only `read:packages`. Railway encrypts them and hides them from users of
  the template, who pull through them without seeing them.
- Private registry deployments need Railway's **Pro** plan, and services with hidden registry credentials have SSH
  disabled and their image source locked for users (so no `railway ssh`, which the restore above uses).
- Anyone deploying the template then pulls with that token: use a dedicated token, and revoke it when the image is
  public.

Once the package is public (GitHub → the package → **Package settings → Change visibility**), drop the credentials:
Railway pulls public GHCR images without them, on every plan. Making the repository or the package public is the
maintainer's decision; nothing here does it.

Railway does not offer template updates for image-based services; users follow the image tag instead
([Updating](#updating)).
