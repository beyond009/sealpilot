# SealPilot: one binary with the web UI embedded. Used by docker-compose.yml, the Railway template
# (docs/railway.md) and .github/workflows/image.yml (the prebuilt image on GHCR).
#
# Layers are ordered so a code change rebuilds only SealPilot's own crates: the npm install and every Rust
# dependency are cached layers (cargo-chef) that change only with the lockfiles. No BuildKit cache mounts: Railway
# accepts them only with the service's id written into the Dockerfile, which a template cannot know.

# Rust toolchain plus cargo-chef, built from crates.io at a fixed version.
FROM rust:1-bookworm AS chef
RUN cargo install cargo-chef --locked --version 0.1.78
WORKDIR /src

# Only the browser parts of the built-in plugins (plugin.toml, client/) reach the web build, so changing a
# plugin's Rust code does not rebuild the UI.
FROM debian:bookworm-slim AS plugin-clients
COPY plugins /plugins
RUN find /plugins -mindepth 2 -maxdepth 2 ! -name plugin.toml ! -name client -exec rm -rf {} +

# Web UI
FROM node:22-bookworm-slim AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY web/ ./
COPY --from=plugin-clients /plugins /src/plugins
# The custom-rules plugin's demo shows its spec (imported with ?raw).
COPY docs/custom-rules.md /src/docs/custom-rules.md
RUN npm run build

# The dependency graph only (Cargo.toml and Cargo.lock files): unchanged by edits to source files.
FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

# Server (embeds the UI). CARGO_PROFILE: release-docker (the default: no cross-crate LTO, 16 codegen units, peak
# about 2 GB) or release (fat LTO, one codegen unit: a 30% smaller binary, but about 4x slower and 10 GB of memory
# in the last step). Measured in docs/binary-size.md.
FROM chef AS server
ARG CARGO_PROFILE=release-docker
COPY --from=planner /src/recipe.json recipe.json
RUN cargo chef cook --profile "$CARGO_PROFILE" --locked -p sealpilot --recipe-path recipe.json
COPY . .
COPY --from=web /src/web/dist web/dist
# No --features: the test-only `e2e-mock` feature stays off, and the grep proves it (its marker is only in such a build).
RUN cargo build --profile "$CARGO_PROFILE" --locked -p sealpilot \
    && ! grep -q -a SEALPILOT_E2E_EXCHANGE_URL "target/$CARGO_PROFILE/sealpilot" \
    && cp "target/$CARGO_PROFILE/sealpilot" /usr/local/bin/sealpilot

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tzdata && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 sealpilot \
    && useradd --system --uid 10001 --gid 10001 --home /app --shell /usr/sbin/nologin sealpilot \
    && mkdir -p /app/data /app/secrets && chown sealpilot:sealpilot /app/data /app/secrets
COPY --from=server /usr/local/bin/sealpilot /usr/local/bin/sealpilot
COPY scripts/docker-entrypoint.sh /usr/local/bin/docker-entrypoint
RUN chmod 755 /usr/local/bin/docker-entrypoint
WORKDIR /app
ENV SEALPILOT_BIND=0.0.0.0:8080 SEALPILOT_DATA_DIR=/app/data SEALPILOT_MASTER_KEY_FILE=/app/secrets/master.key
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s CMD ["/bin/bash", "-c", "exec 3<>/dev/tcp/127.0.0.1/8080 && printf 'GET /health HTTP/1.0\\r\\n\\r\\n' >&3 && grep -q '\"ok\":true' <&3"]
# Starts as root only to give the data and secrets folders to the sealpilot user, then runs the server as that
# user (scripts/docker-entrypoint.sh). There is no USER line on purpose; `docker run --user` still works.
ENTRYPOINT ["docker-entrypoint"]
CMD ["sealpilot"]
