#!/usr/bin/env bash
# Builds the example WASM plugins and the sealpilot-wasm-host test fixtures,
# turns them into components and copies them to crates/wasm-host/tests/fixtures/.
#
# Needs the wasm32-unknown-unknown and wasm32-wasip2 targets:
#   rustup target add wasm32-unknown-unknown wasm32-wasip2
# Usage: scripts/build-wasm-plugins.sh        (JOBS=3 by default)
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT="$ROOT/crates/wasm-host/tests/fixtures"
JOBS=${JOBS:-3}
cd "$ROOT"

# The componentizer, built for the host with the normal flags.
CARGO_TARGET_DIR="$ROOT/target" cargo build -q -j "$JOBS" -p sealpilot-wasm-host --features cli --bin sp-wasm
SP_WASM="$ROOT/target/debug/sp-wasm"

# Guests: keep local paths out of the binaries.
export CARGO_TARGET_DIR="$ROOT/target/wasm-guests"
export RUSTFLAGS="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=${RUSTUP_HOME:-$HOME/.rustup}=/rustup --remap-path-prefix=$ROOT=/sealpilot"
REL="$CARGO_TARGET_DIR/wasm32-unknown-unknown/release"
mkdir -p "$OUT"

build() { cargo build -q -j "$JOBS" --release --target "$@"; }

build wasm32-unknown-unknown --manifest-path plugins-examples/Cargo.toml
"$SP_WASM" componentize "$REL/acme_stats.wasm" "$OUT/acme-stats.wasm"
"$SP_WASM" componentize "$REL/acme_ntfy.wasm" "$OUT/acme-ntfy.wasm"

GUESTS=crates/wasm-host/guests/Cargo.toml
build wasm32-unknown-unknown --manifest-path "$GUESTS"
"$SP_WASM" componentize "$REL/hostile_analyzer.wasm" "$OUT/hostile-analyzer.wasm"
"$SP_WASM" componentize "$REL/hostile_exchange.wasm" "$OUT/hostile-exchange.wasm"
"$SP_WASM" componentize "$REL/hostile_leaky.wasm" "$OUT/hostile-leaky.wasm"

# An analyzer that also imports the vault: the host must reject it.
build wasm32-unknown-unknown --manifest-path "$GUESTS" -p hostile-analyzer --features overreach
"$SP_WASM" componentize "$REL/hostile_analyzer.wasm" "$OUT/hostile-overreach.wasm" || true

# Built for wasm32-wasip2 with std::fs: imports wasi:filesystem and more.
build wasm32-wasip2 --manifest-path "$GUESTS" -p hostile-analyzer --features wasi-fs
cp "$CARGO_TARGET_DIR/wasm32-wasip2/release/hostile_analyzer.wasm" "$OUT/hostile-wasi.wasm"

if grep -l -a -e "$HOME" -e "$ROOT" "$OUT"/*.wasm; then
    echo "error: local paths leaked into the components above" >&2
    exit 1
fi
ls -l "$OUT"
