#!/bin/sh
# Compare releases using the same workload and alternating run order.
# Usage after cargo fetch --locked: ./tools/compare-vehicles.sh <base_commit> [rounds]
set -eu
cd "$(dirname "$0")/.."
base="$(git rev-parse --verify "${1:?usage: compare-vehicles.sh <base_commit> [rounds]}^{commit}")"
rounds="${2:-3}"
case "$rounds" in ''|0*|*[!0-9]*) echo "Expected a positive round count" >&2; exit 2;; esac
mkdir -p .local
run="$(mktemp -d "$PWD/.local/vehicles.XXXXXXXX")"
mkdir "$run/base"
git archive --format=tar -o "$run/base.tar" "$base" Cargo.lock Cargo.toml crates
tar -xf "$run/base.tar" -C "$run/base"
mkdir -p "$run/base/crates/sim/examples"
cp crates/sim/examples/vehicle_routes.rs "$run/base/crates/sim/examples/"
build() {
    cargo +stable build --locked --offline --release -p rera21-sim --example vehicle_routes \
        --manifest-path "$1/Cargo.toml" --target-dir "$run/$2" >&2
}
build "$run/base" before
build "$PWD" after
out="$run/results.csv"
echo "Results: $out" >&2
round=1
while [ "$round" -le "$rounds" ]; do
    order='before after'
    if [ $((round % 2)) -eq 0 ]; then order='after before'; fi
    for version in $order; do
        for ticks in 240 1600; do
            scenario=both
            if [ "$ticks" -ne 240 ]; then scenario=wall; fi
            "$run/$version/release/examples/vehicle_routes" 1 "$ticks" "$scenario" 300 > "$run/sample.csv"
            if [ ! -s "$out" ]; then
                sed -n '1s/^/version,round,/p' "$run/sample.csv" > "$out"
            fi
            sed "1d;s/^/$version,$round,/" "$run/sample.csv" >> "$out"
        done
    done
    round=$((round + 1))
done
cat "$out"
