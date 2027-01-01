#!/bin/sh
# Build the battle and media targets. Keep the stable, import-free Wasm ABI available.
set -eu
cd "$(dirname "$0")/.."
dest=${CARGO_TARGET_DIR:-target}/web
build=${CARGO_TARGET_DIR:-target}/web-build
mkdir -p "${CARGO_TARGET_DIR:-target}"
tmp=$(mktemp -d "${CARGO_TARGET_DIR:-target}/.rera21-web.XXXXXX")
cleanup() {
  if [ -d "$tmp/previous" ] && [ ! -e "$dest" ]; then
    mv "$tmp/previous" "$dest" || return
  fi
  rm -rf "$tmp"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
out=$tmp/new
mkdir "$out"
cargo build --locked --release -p rera21-match --lib --target wasm32-unknown-unknown "$@"
cp "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/rera21_match.wasm" "$out/serial.wasm"
cargo build --locked --release -p rera21-media --lib --target wasm32-unknown-unknown
cp "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/rera21_media.wasm" "$out/media.wasm"
cp sdk/web/rera21-match.mjs sdk/web/battle-worker.mjs sdk/web/rera21-movie.mjs "$out/"
# Rebuild std with atomic waits and TLS only for the worker-enabled artifact.
RUSTFLAGS="-C target-feature=+atomics,+bulk-memory,+mutable-globals -C link-arg=--shared-memory -C link-arg=--import-memory -C link-arg=--max-memory=2147483648 -C link-arg=--export=__wasm_init_tls -C link-arg=--export=__tls_size -C link-arg=--export=__tls_align -C link-arg=--export=__tls_base" \
cargo +"${RERA21_NIGHTLY:-nightly}" build -Z build-std=std,panic_abort --locked --release \
  --target-dir "$build" -p rera21-match --lib --target wasm32-unknown-unknown --features web-threads "$@"
wasm-bindgen --target web --no-typescript --out-name threaded --out-dir "$out" \
  "$build/wasm32-unknown-unknown/release/rera21_match.wasm"

# Publish only a complete build. Keep the previous artifacts on failure.
if [ -e "$dest" ]; then mv "$dest" "$tmp/previous"; fi
mv "$out" "$dest"
