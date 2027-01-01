#!/usr/bin/env bash
# Local SDK build. Signing and installation are separate, explicit steps.
set -euo pipefail
cd "$(dirname "$0")"
root=$(cd ../.. && pwd)
case "${1:-}" in
    ''|--check-java) ;;
    *) echo 'Usage: ./build.sh [--check-java]' >&2; exit 2 ;;
esac
sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}
tools="$sdk/build-tools/${ANDROID_BUILD_TOOLS:-35.0.1}"
platform="$sdk/platforms/android-35/android.jar"
if [[ -z "${JAVA_HOME:-}" && -d '/Applications/Android Studio.app/Contents/jbr/Contents/Home' ]]; then
    export JAVA_HOME='/Applications/Android Studio.app/Contents/jbr/Contents/Home'
fi
export PATH="${JAVA_HOME:?Set JAVA_HOME to your JDK 17+ install}/bin:$PATH"
[[ -x "$tools/aapt2" && -f "$platform" ]] || {
    echo "Install platform android-35 and build-tools 35.0.1 under $sdk" >&2
    exit 1
}
version=${RERA21_VERSION:-}
if [[ -z "$version" ]]; then
    version=$(awk -F'"' '/^\[/ { shared = ($0 == "[workspace.package]") }
        shared && /^version[ ]*=/ {print $2; exit}' "$root/Cargo.toml")
fi
code=${RERA21_VERSION_CODE:-1}
manifest=AndroidManifest.xml
output=build/RERA21-android-arm64-unsigned.apk
bundle=${RERA21_BUNDLE_DIR:-}
if [[ -n "$bundle" ]]; then
    output=${RERA21_ANDROID_OUT:?Set RERA21_ANDROID_OUT outside the repository}
    [[ "$bundle" == /* && "$output" == /* ]] || { echo "Use absolute paths" >&2; exit 1; }
    private_manifest=$(python3 bundle.py prepare "$bundle" "$output")
    tmp=$(mktemp -d "$(dirname "$output")/tmp.XXXXXX")
else
    mkdir -p build
    tmp=$(mktemp -d "$PWD/build/tmp.XXXXXX")
fi
trap 'rm -rf -- "$tmp"' EXIT
if [[ -n "$bundle" ]]; then
    manifest="$tmp/AndroidManifest.xml"
    printf '%s\n' "$private_manifest" > "$manifest"
fi
mkdir "$tmp/gen" "$tmp/classes" "$tmp/dex"
cp -R res "$tmp/res"
mkdir -p "$tmp/res/drawable-nodpi"
cp "$root/crates/engine-core/branding/Icon.png" "$tmp/res/drawable-nodpi/app_icon.png"
"$tools/aapt2" compile --dir "$tmp/res" -o "$tmp/res.zip"
"$tools/aapt2" link -I "$platform" --manifest "$manifest" --version-code "$code" \
    --version-name "${version:?Set RERA21_VERSION}" --java "$tmp/gen" -o "$tmp/base.apk" "$tmp/res.zip"
javac -encoding UTF-8 --release 11 -classpath "$platform" -d "$tmp/classes" \
    "$tmp/gen/com/rera21/android/R.java" java/com/rera21/android/*.java
jar cf "$tmp/classes.jar" -C "$tmp/classes" .
"$tools/d8" --min-api 28 --lib "$platform" --output "$tmp/dex" "$tmp/classes.jar"
(cd "$tmp/dex" && zip -q -0 ../base.apk classes.dex)
if [[ "${1:-}" != --check-java ]]; then
    ndk=${ANDROID_NDK_HOME:-$sdk/ndk/28.2.13676358}
    host=$(uname -s | tr '[:upper:]' '[:lower:]')
    bin="$ndk/toolchains/llvm/prebuilt/$host-x86_64/bin"
    lib=${RERA21_ANDROID_LIB:-}
    if [[ -z "$lib" ]]; then
        export CC_aarch64_linux_android="$bin/aarch64-linux-android28-clang"
        export CXX_aarch64_linux_android="$bin/aarch64-linux-android28-clang++"
        export AR_aarch64_linux_android="$bin/llvm-ar"
        export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
        [[ -x "$CC_aarch64_linux_android" ]] || { echo "Check ANDROID_NDK_HOME" >&2; exit 1; }
        export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
        cargo build --offline --locked -p rera21-android --target aarch64-linux-android --release
        lib="$CARGO_TARGET_DIR/aarch64-linux-android/release/librera21_android.so"
    fi
    "$bin/llvm-readelf" -h "$lib" >"$tmp/elf"
    grep -Eq 'Machine: +AArch64' "$tmp/elf" || { echo 'Expected an arm64-v8a library' >&2; exit 1; }
    "$bin/llvm-nm" -D --defined-only "$lib" >"$tmp/symbols"
    for entry in ANativeActivity_onCreate Java_com_rera21_android_MainActivity_native{Attach,Detach,Resumed,Insets,Picked}; do
        grep -q " $entry\$" "$tmp/symbols" || { echo "Missing export $entry" >&2; exit 1; }
    done
    mkdir -p "$tmp/lib/arm64-v8a"
    cp "$lib" "$tmp/lib/arm64-v8a/librera21_android.so"
    (cd "$tmp" && zip -q -0 base.apk lib/arm64-v8a/librera21_android.so)
    if [[ -n "$bundle" ]]; then
        python3 bundle.py append "$bundle" "$tmp/base.apk"
    fi
fi
"$tools/zipalign" -P 16 -f 4 "$tmp/base.apk" "$tmp/aligned.apk"
"$tools/zipalign" -P 16 -c 4 "$tmp/aligned.apk"
"$tools/aapt2" dump badging "$tmp/aligned.apk" | sed -n '1p; /^native-code:/p'
if [[ "${1:-}" == --check-java ]]; then
    echo 'Checked Java, resources, manifest, DEX and APK alignment. No installable package produced.'
else
    mv "$tmp/aligned.apk" "$output"
    echo "$(cd "$(dirname "$output")" && pwd)/$(basename "$output")"
fi
