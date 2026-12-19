#!/usr/bin/env bash
# Rebuild a listed plugin from its pinned source, in containers.
#
#   plugin.sh fetch  <plugins/ID.toml> <work>   clone the pinned commit twice (a/, b/), lint the source
#   plugin.sh build  <work>                     fetch toolchain + crates (network), build a/ offline
#   plugin.sh repro  <plugins/ID.toml> <work> <out>  build b/ offline, client bundles, pack both, compare
#   plugin.sh audit  <work> <deny.toml>         cargo-deny and cargo-audit on the source
#
# Plugin code (build scripts, proc macros, npm build scripts) only ever runs in
# a container: no network, no credentials, no capabilities, read-only tools.
# The runner's GITHUB_TOKEN is never passed in. Expects the environment from
# .github/tools.env and sp-plugin, cargo-deny, cargo-audit in $SP_TOOLS.
set -euo pipefail

die() { echo "::error::$*" >&2; exit 1; }

run_in() { # run_in <network> <image> <cmd...>
    local net=$1 image=$2; shift 2
    docker run --rm --network "$net" \
        --user "$(id -u):$(id -g)" --cap-drop ALL --security-opt no-new-privileges \
        --pids-limit 4096 --memory 8g \
        -e HOME=/tmp -e CARGO_HOME=/cache/cargo -e RUSTUP_HOME=/cache/rustup \
        -e PATH=/cache/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
        -e npm_config_cache=/cache/npm -e SOURCE_DATE_EPOCH=0 -e CARGO_INCREMENTAL=0 \
        -v "$WORK/cache:/cache" -v "$WORK/a:/work/a" -v "$WORK/b:/work/b" \
        -v "$SP_TOOLS:/tools:ro" \
        "$image" "$@"
}

stage=${1:-}; shift || true
case "$stage" in
fetch)
    entry=$1 WORK=$2
    repo=$(sp-plugin entry get "$entry" repo)
    commit=$(sp-plugin entry get "$entry" commit)
    mkdir -p "$WORK/cache/cargo" "$WORK/cache/rustup" "$WORK/cache/npm"
    here=$(dirname "$0")
    "$here/fetch.sh" "$repo" "$commit" "$WORK/a"
    "$here/fetch.sh" "$repo" "$commit" "$WORK/b"
    # Static checks before anything from the plugin runs (refuses e.g. a
    # rust-toolchain.toml `path`, which would run a repo-supplied binary).
    sp-plugin lint "$WORK/a" --format github
    sp-plugin entry lint "$entry" --manifest "$WORK/a/plugin.toml" --plugins-dir "$(dirname "$entry")" --format github
    ;;
build)
    WORK=$1
    # Network on: install the pinned toolchain and download crates. Nothing is compiled.
    # CARGO_HOME and RUSTUP_HOME live in the writable cache (the container runs
    # as the runner's uid), so the image's rustup is copied there first and the
    # cargo/rustc proxies point at it.
    run_in bridge "$RUST_IMAGE" bash -euc '
        mkdir -p /cache/cargo/bin
        cp /usr/local/cargo/bin/rustup /cache/cargo/bin/rustup
        for p in cargo rustc rustdoc; do ln -sf rustup "/cache/cargo/bin/$p"; done
        cd /work/a
        rustup toolchain install
        rustup target add wasm32-unknown-unknown
        cargo fetch --locked --target wasm32-unknown-unknown'
    # Network off: compile.
    run_in none "$RUST_IMAGE" /tools/sp-plugin build /work/a --offline --skip-client -j 2
    ;;
repro)
    entry=$1 WORK=$2 OUT=$3
    mkdir -p "$OUT"
    run_in none "$RUST_IMAGE" /tools/sp-plugin build /work/b --offline --skip-client -j 2
    if [[ -f "$WORK/a/client/package.json" ]]; then
        [[ -f "$WORK/a/client/package-lock.json" ]] || die "client/package-lock.json is required"
        for side in a b; do
            run_in bridge "$NODE_IMAGE" sh -euc "cd /work/$side/client && npm ci --ignore-scripts --no-audit --no-fund"
            run_in none "$NODE_IMAGE" sh -euc "cd /work/$side/client && npm run build"
        done
    fi
    sp-plugin pack "$WORK/a" -o "$WORK/a.spx"
    sp-plugin pack "$WORK/b" -o "$WORK/b.spx"
    ha=$(sha256sum "$WORK/a.spx" | cut -d' ' -f1)
    hb=$(sha256sum "$WORK/b.spx" | cut -d' ' -f1)
    if [[ "$ha" != "$hb" ]]; then
        (cd "$WORK" && mkdir -p xa xb && cd xa && unzip -q ../a.spx && cd ../xb && unzip -q ../b.spx && cd .. && diff -r xa xb) || true
        die "not reproducible: two builds from the same commit differ ($ha vs $hb)"
    fi
    # Equal to plugin.toml's id and version: `entry lint --manifest` checked that.
    id=$(sp-plugin entry get "$entry" id)
    version=$(sp-plugin entry get "$entry" version)
    file="$id-$version.spx"
    [[ "$file" =~ ^[a-z0-9.-]+-[0-9A-Za-z.+-]+\.spx$ ]] || die "unexpected package name $file"
    cp "$WORK/a.spx" "$OUT/$file"
    echo "reproducible: $ha  $file"
    echo "spx=$OUT/$file" >> "${GITHUB_OUTPUT:-/dev/null}"
    echo "sha256=$ha" >> "${GITHUB_OUTPUT:-/dev/null}"
    ;;
audit)
    WORK=$1 DENY=$2
    cp "$DENY" "$WORK/a/.sp-deny.toml"
    # Network on (advisory database). Runs cargo metadata only; nothing is compiled.
    run_in bridge "$RUST_IMAGE" bash -euc '
        cd /work/a
        /tools/cargo-deny --manifest-path Cargo.toml --config .sp-deny.toml check
        /tools/cargo-audit audit --file Cargo.lock --deny unsound --deny yanked'
    rm -f "$WORK/a/.sp-deny.toml"
    ;;
*)
    die "usage: plugin.sh fetch|build|repro|audit …"
    ;;
esac
