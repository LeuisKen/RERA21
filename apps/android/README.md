# Android host

The SDK example runs `rera21-engine-core` in a landscape NativeActivity. The
host supplies Android services, storage paths and cutout insets. The client
owns rendering, controls, menus and gameplay.

## Local arm64 build

Use Android SDK platform 35, build-tools 35.0.1, NDK 28.2.13676358, a JDK 17+
and `zip` on macOS or Linux. Set `ANDROID_HOME` and `JAVA_HOME`. The default
paths on macOS use the standard Android SDK and Android Studio JDK. To choose
another toolchain, set `ANDROID_NDK_HOME` or `ANDROID_BUILD_TOOLS`.

Run from this directory with the Rust target `aarch64-linux-android` installed
and the locked dependencies available in Cargo's local cache.

```sh
./build.sh --check-java
./build.sh
```

The first command validates resources, manifest, Java, DEX and APK alignment.
The second performs an offline release build and checks the native entry points
before writing `build/RERA21-android-arm64-unsigned.apk`. To package a prebuilt
library, set `RERA21_ANDROID_LIB` to the path of `librera21_android.so`.
The package uses the workspace version and version code 1 unless you set
`RERA21_VERSION` and `RERA21_VERSION_CODE`.

Sign with a local test key before installing. Keep credentials outside the
repository. To upgrade an existing install, use the same signing key.

```sh
tools="$ANDROID_HOME/build-tools/35.0.1"
"$tools/apksigner" sign --ks "$TEST_KEYSTORE" --out build/test.apk build/RERA21-android-arm64-unsigned.apk
"$tools/apksigner" verify build/test.apk
"$ANDROID_HOME/platform-tools/adb" install -r build/test.apk
```

## Optional private data package

The default build includes no game data. For a local test with archives you are
authorized to package, set both variables below. Use absolute paths outside
the checkout. The input directory must contain only regular MIX files, including
the base game, and the output directory must already exist.

```sh
RERA21_BUNDLE_DIR="$HOME/GameData/selected-mix" \
RERA21_ANDROID_OUT="$HOME/Builds/local-unsigned.apk" ./build.sh
```

This option requires Python 3.9+ and produces a large APK. Allow room on the
device for the installed APK and a separate copy of the unpacked archives.
The private launcher prepares the files in the background before starting
the native client. It verifies each archive during extraction and publishes
the new directory atomically. A failed update preserves the earlier installation.
Subsequent launches reuse that directory until the packaged inventory changes.

## Device checks

Use an arm64 device running Android 9+ with OpenGL ES 3 or newer. Vulkan is
optional.

- Select a local ZIP, MIX, mod file, map (.map, .mpr, .yrm or .mmx) or folder
  in the system document picker. The host requests read access for that
  selection and copies it to private storage.
  ZIPs and loose map or mod files stay in app files through Activity recreation.
  The next cold start clears staged copies and interrupted imports. Folders
  and MIX files persist so linked sources survive restarts. Identical
  selections reuse their slot
  even if a provider changes its listing order. Import external changes
  again. A provider still loading its results prompts a retry.
- Cancel the picker and a folder copy. Verify that a cancelled import does
  not change the active path. Oversize, duplicate and unsafe entries must
  fail cleanly. Each selection allows up to 10,000 entries, six nested
  directories, 1 GiB per resource and less than 4 GiB overall. Game ZIPs
  are limited to 1 GiB. The general picker also accepts larger mod ZIPs
  within the ZIP32 budget. The client validates the selected package.
- Verify the Paste action with a text URL. The clipboard is only queried
  on demand. Test startup, save/load and resume with Wi-Fi disabled.
- Rotate through both landscape orientations. Controls should clear the
  camera cutout on either side. With no top cutout, the credits bar should
  sit at the top edge. Swipe down to reveal the system bars and let them
  hide again. The sidebar and its touch targets should stay in place.
- Switch between apps while in a match and verify surface recovery.
