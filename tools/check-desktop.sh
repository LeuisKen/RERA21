#!/bin/sh
# Lightweight native desktop gate: source pattern check, cargo check,
# optional unit tests, optional window smoke.
# Does not touch the web/JS stack or modify the caller's global environment.
set -eu
cd "$(dirname "$0")/.."

JOBS="${CARGO_BUILD_JOBS:-2}"
DO_TEST=0
DO_WINDOW=0
DO_SOURCE_ONLY=0
SNAP=artifacts/desktop-smoke.png

usage() {
  printf '%s\n' "usage: sh tools/check-desktop.sh [--source-only] [--test] [--window [desktop-args...]]"
  printf '%s\n' "  default       pattern check, then cargo check --locked --offline --all-targets -p rera21-desktop -p rera21-engine-core -p rera21-client -p rera21-match"
  printf '%s\n' "  --source-only pattern check only (no compile); scans apps/desktop and crates/{engine-core,client,sim,match}/src *.rs"
  printf '%s\n' "  --test        cargo test --locked --offline -p rera21-desktop -p rera21-engine-core -p rera21-client -p rera21-match -p rera21-sim"
  printf '%s\n' "  --window      sh tools/desktop.sh --direct --frames 90 --snapshot $SNAP [desktop-args...]"
  printf '%s\n' "                remaining args after --window are passed through (e.g. --assets DIR)"
}

# Source pattern check: review hits (especially long numeric literals). Not binary analysis.
# Scans regular *.rs files only. Uses find/grep (no rg/node/python).
run_source_check() {
  printf 'stage source: pattern check (long numeric literals need review; not binary analysis)\n'

  for root in apps/desktop/src crates/engine-core/src crates/client/src crates/sim/src crates/match/src; do
    if [ ! -d "$root" ]; then
      printf 'fail source: missing directory %s\n' "$root" >&2
      exit 1
    fi
  done

  # Collect paths; surface find failures (do not swallow).
  list_file=$(mktemp "${TMPDIR:-/tmp}/rera21-source-check.XXXXXX") || {
    printf 'fail source: could not create temp file\n' >&2
    exit 1
  }
  trap 'rm -f "$list_file"' EXIT
  set +e
  find apps/desktop/src crates/engine-core/src crates/client/src crates/sim/src crates/match/src \
    -type f -name '*.rs' -print >"$list_file"
  find_rc=$?
  set -e
  if [ "$find_rc" -ne 0 ]; then
    printf 'fail source: find failed (exit %s)\n' "$find_rc" >&2
    exit 1
  fi
  LC_ALL=C sort -o "$list_file" "$list_file" || {
    printf 'fail source: sort failed\n' >&2
    exit 1
  }

  # Macros: asm / global_asm / naked_asm / llvm_asm with optional space before !.
  # Names: sub_|loc_|dword_|qword_|byte_ plus 5+ hex digits.
  # Literals: 0x, optional underscores, then 6+ hex digits (underscores between digits ok).
  # Asm directives: dot preceded by BOL/space/quote/semicolon; name then space/quote/EOL
  # (skips Rust method calls like .byte() / .word() / .long()).
  pat_asm='(^|[^A-Za-z0-9_])(asm|global_asm|naked_asm|llvm_asm)[[:space:]]*!'
  pat_name='(^|[^A-Za-z0-9_])(sub|loc|dword|qword|byte)_[0-9A-Fa-f]{5,}([^A-Za-z0-9_]|$)'
  pat_hex='0x_*([0-9A-Fa-f]_*){6,}'
  pat_dir='(^|[[:space:]"'"'"';])\.(byte|long|word|quad|short|ascii|asciz)([[:space:]"'"'"']|$)'

  hit=0
  while IFS= read -r file || [ -n "$file" ]; do
    [ -n "$file" ] || continue
    if [ ! -f "$file" ]; then
      printf 'fail source: not a regular file: %s\n' "$file" >&2
      exit 1
    fi

    # grep: 0 = match, 1 = no match, other = searcher error (must not swallow).
    # -H/-n list file and line; do not invent address samples in this script.
    set +e
    out=$(grep -HnE -e "$pat_asm" -e "$pat_name" -e "$pat_hex" -e "$pat_dir" -- "$file" 2>&1)
    rc=$?
    set -e
    if [ "$rc" -eq 0 ]; then
      printf '%s\n' "$out"
      hit=1
    elif [ "$rc" -ne 1 ]; then
      printf 'fail source: searcher error (exit %s) on %s\n' "$rc" "$file" >&2
      if [ -n "$out" ]; then
        printf '%s\n' "$out" >&2
      fi
      exit 1
    fi
  done <"$list_file"

  if [ "$hit" -ne 0 ]; then
    printf 'fail source: pattern check hit (review listed lines)\n' >&2
    exit 1
  fi

  printf 'ok source: pattern check\n'
  rm -f "$list_file"
  trap - EXIT
}

while [ $# -gt 0 ]; do
  case "$1" in
    -h|--help)
      usage
      exit 0
      ;;
    --source-only)
      DO_SOURCE_ONLY=1
      shift
      ;;
    --test)
      DO_TEST=1
      shift
      ;;
    --window)
      DO_WINDOW=1
      shift
      break
      ;;
    *)
      printf 'unknown argument: %s\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

run_source_check

if [ "$DO_SOURCE_ONLY" -eq 1 ]; then
  exit 0
fi

printf 'stage check: cargo check -p rera21-desktop -p rera21-engine-core -p rera21-client -p rera21-match\n'
cargo check --locked --offline --all-targets -j"$JOBS" -p rera21-desktop -p rera21-engine-core -p rera21-client -p rera21-match
printf 'ok check -p rera21-desktop -p rera21-engine-core -p rera21-client -p rera21-match\n'

if [ "$DO_TEST" -eq 1 ]; then
  printf 'stage test: cargo test -p rera21-desktop -p rera21-engine-core -p rera21-client -p rera21-match -p rera21-sim\n'
  cargo test --locked --offline -j"$JOBS" -p rera21-desktop -p rera21-engine-core -p rera21-client -p rera21-match -p rera21-sim
  printf 'ok test -p rera21-desktop -p rera21-engine-core -p rera21-client -p rera21-match -p rera21-sim\n'
fi

if [ "$DO_WINDOW" -eq 1 ]; then
  mkdir -p artifacts
  # Drop any prior snapshot so a failed run cannot look like success.
  rm -f "$SNAP"
  if [ -e "$SNAP" ]; then
    printf 'fail window: could not remove stale snapshot %s\n' "$SNAP" >&2
    exit 1
  fi

  printf 'stage window: desktop.sh --direct --frames 90 --snapshot %s\n' "$SNAP"
  sh tools/desktop.sh --direct --frames 90 --snapshot "$SNAP" "$@"

  if [ ! -f "$SNAP" ]; then
    printf 'fail window: snapshot missing after run: %s\n' "$SNAP" >&2
    exit 1
  fi
  if [ ! -s "$SNAP" ]; then
    printf 'fail window: snapshot empty: %s\n' "$SNAP" >&2
    exit 1
  fi

  # PNG signature 89 50 4E 47 0D 0A 1A 0A — reject non-PNG leftovers.
  magic=$(dd if="$SNAP" bs=8 count=1 2>/dev/null | od -An -tx1 | tr -d ' \n')
  case "$magic" in
    89504e470d0a1a0a) ;;
    *)
      printf 'fail window: snapshot is not a PNG (magic=%s): %s\n' "$magic" "$SNAP" >&2
      exit 1
      ;;
  esac

  printf 'ok window %s\n' "$SNAP"
fi
