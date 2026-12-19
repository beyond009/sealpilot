# Web UI
FROM node:22-bookworm-slim AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY web/ ./
# Browser parts of the built-in plugins (bundled into dist/plugins/<id>/).
COPY plugins /src/plugins
RUN npm run build

# Server (embeds the UI)
FROM rust:1-bookworm AS server
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY plugins plugins
COPY wit wit
COPY --from=web /src/web/dist web/dist
RUN cargo build --release --locked -p sealpilot

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tzdata && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home /app sealpilot && mkdir -p /app/data /app/secrets && chown sealpilot /app/data /app/secrets
COPY --from=server /src/target/release/sealpilot /usr/local/bin/sealpilot
USER sealpilot
WORKDIR /app
ENV SEALPILOT_BIND=0.0.0.0:8080 SEALPILOT_DATA_DIR=/app/data SEALPILOT_MASTER_KEY_FILE=/app/secrets/master.key
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s CMD ["/bin/sh", "-c", "exec 3<>/dev/tcp/127.0.0.1/8080 && printf 'GET /health HTTP/1.0\\r\\n\\r\\n' >&3 && grep -q '\"ok\":true' <&3"]
CMD ["sealpilot"]
