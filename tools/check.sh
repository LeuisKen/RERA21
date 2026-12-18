#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
cargo fmt --all -- --check
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
cargo clippy --locked --offline --workspace --lib --target wasm32-unknown-unknown -- -D warnings
cargo test --locked --offline --workspace
cargo test --locked --offline --release -p rera21-sim -p rera21-client -p rera21-assets -p rera21-render-api -p rera21-profiles
cargo bench --locked --offline -p rera21-sim --bench spatial
cargo build --locked --offline -p rera21-probe --bin rera21-probe
cargo build --locked --offline -p rera21-probe --lib --target wasm32-unknown-unknown
node tools/wasm.mjs
cargo build --locked --offline -p rera21-match --bin rera21-match
cargo build --locked --offline -p rera21-match --lib --target wasm32-unknown-unknown
node tools/platform.mjs
# Optional real GPU validation. Missing hardware must not look like a successful render.
if [ "${RERA21_PREVIEW:-0}" = 1 ]; then
  cargo clippy --locked --offline -p rera21-render-wgpu --features preview --all-targets -- -D warnings
  cargo run --locked --offline -p rera21-render-wgpu --features preview --example world
fi
