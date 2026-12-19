#!/bin/sh
# Offline release build of rera21-desktop, then exec with the same arguments.
set -eu
cd "$(dirname "$0")/.."

cargo build -j"${CARGO_BUILD_JOBS:-2}" --locked --offline --release -p rera21-desktop
exec "${CARGO_TARGET_DIR:-target}/release/rera21-desktop" "$@"
