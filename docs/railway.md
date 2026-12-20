# Railway template

The **Deploy on Railway** button in the READMEs opens a Railway template. A template is created once in the Railway
dashboard (Railway's file-based config, `railway.toml`, is deprecated and cannot declare volumes or variables anyway).

## Create the template

Railway dashboard → Workspace → **Templates** → **New Template**, add one service from this GitHub repository, and set:

| Setting | Value | Why |
| --- | --- | --- |
| Source | this repository, branch `main` | Railway builds the `Dockerfile` it finds at the root. |
| Volume | mount path `/app/data` | The SQLite database (`SEALPILOT_DATA_DIR=/app/data` in the image). |
| Variable `SEALPILOT_MASTER_KEY` | `${{secret(64, "abcdef0123456789")}}` | A random 32-byte master key as 64 hex digits, generated per deploy of the template and kept apart from the volume. |
| Variable `SEALPILOT_SECURE_COOKIE` | `true` | Railway serves the domain over HTTPS. |
| Variable `RAILWAY_RUN_UID` | `0` | The image runs as a non-root user, and Railway volumes are mounted owned by root. |
| Networking | generate a Railway domain, target port `8080` | The server listens on `0.0.0.0:8080` in the image. |
| Healthcheck path | `/health` | Returns `{"ok":true}` once the server is up. |

Describe the variables in the template so users know `SEALPILOT_MASTER_KEY` must be backed up and never changed
afterwards (changing it makes stored keys unreadable).

Publish it (or keep it unpublished: its link works either way), copy the template code from its URL
(`https://railway.com/new/template/<code>`), and put it in the button links of `README.md` and `README.zh-CN.md` (currently `gHUcG5`).

The template deploys from the public GitHub repository. A template built from a fork that is not public can only be
deployed by accounts with access to that fork.

## Notes for users

- Railway's regions: US West, US East, EU West (Amsterdam), Southeast Asia (Singapore). Binance refuses US addresses,
  so Binance users must pick EU West or Southeast Asia.
- One volume per service and no replicas with a volume; SealPilot is single-instance anyway.
- The setup token is printed in the deploy logs on first start.

## Current template

`gHUcG5` was created through Railway's API with the settings above, plus `PORT=8080` so Railway picks the domain's
target port, and `requiredMountPath: /app/data`. Its config can be read back with the GraphQL query
`template(code: "gHUcG5") { serializedConfig }`.
