#!/bin/sh
set -eu

cd "$(dirname "$0")/.."

BUILD_SIM=0
BUILD_DEVICE=0
PROFILE="release"
CARGO_FLAG="--release"
RUN_XCODEGEN=1

for arg in "$@"; do
  case "$arg" in
    --sim)
      BUILD_SIM=1
      ;;
    --device)
      BUILD_DEVICE=1
      ;;
    --all)
      BUILD_SIM=1
      BUILD_DEVICE=1
      ;;
    --debug)
      PROFILE="debug"
      CARGO_FLAG=""
      ;;
    --release)
      PROFILE="release"
      CARGO_FLAG="--release"
      ;;
    --no-xcodegen)
      RUN_XCODEGEN=0
      ;;
    -h|--help)
      cat <<'EOF'
Usage: sh tools/build-ios.sh [--sim] [--device] [--all] [--debug|--release] [--no-xcodegen]
Defaults: --all --release (builds both simulator and device static libraries and runs xcodegen).
EOF
      exit 0
      ;;
    *)
      echo "error: unknown option '$arg'" >&2
      exit 2
      ;;
  esac
done

if [ "$BUILD_SIM" -eq 0 ] && [ "$BUILD_DEVICE" -eq 0 ]; then
  BUILD_SIM=1
  BUILD_DEVICE=1
fi

export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-16.0}"

build_target() {
  target="$1"
  platform_dir="$2"
  echo "== Building rera21-ios ($PROFILE) for $target"
  if [ -n "$CARGO_FLAG" ]; then
    cargo build --locked -p rera21-ios --target "$target" "$CARGO_FLAG"
  else
    cargo build --locked -p rera21-ios --target "$target"
  fi
  dest="apps/ios/Libs/$platform_dir"
  mkdir -p "$dest"
  cp "${CARGO_TARGET_DIR:-target}/$target/$PROFILE/librera21_ios.a" "$dest/librera21_ios.a"
  echo "   -> $dest/librera21_ios.a"
}

if [ "$BUILD_SIM" -eq 1 ]; then
  build_target "aarch64-apple-ios-sim" "iphonesimulator"
fi

if [ "$BUILD_DEVICE" -eq 1 ]; then
  build_target "aarch64-apple-ios" "iphoneos"
fi

if [ "$RUN_XCODEGEN" -eq 1 ]; then
  if ! command -v xcodegen >/dev/null 2>&1; then
    echo "error: xcodegen not found (install via 'brew install xcodegen')" >&2
    exit 1
  fi
  echo "== Generating apps/ios/RERA21.xcodeproj"
  xcodegen generate --spec apps/ios/project.yml
fi

echo "PASS: iOS build complete ($PROFILE)"
