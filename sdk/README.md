# Client SDK and official hosts

The main repository maintains one official client and one touch design. The
applications in [apps](../apps) ship that design and serve as runnable SDK
examples. Each example connects the platform to the shared Rust client.
The Android and HarmonyOS hosts are experimental. A successful build does
not imply device or store certification.

| Host | Entry point | Platform responsibilities |
| --- | --- | --- |
| [Desktop](../apps/desktop/README.md) | `rera21-desktop` → `run_desktop` | Process startup, version output and Windows linker options |
| [iOS](../apps/ios/README.md) | Swift → C ABI → `run_native_with_window_hook` | UIKit lifecycle, sandbox, file picker, Core Text, audio session and safe area |
| [Android](../apps/android/README.md) | NativeActivity → `android_main` → `run_android` | Activity, document access, clipboard, insets and the Android event source |
| [Web](../apps/web/README.md) | `page.mjs` → `engine.mjs` → Wasm `Client` | Canvas, browser input, pointer lock, local files, worker and audio output |
| [HarmonyOS NEXT](../apps/harmonyos/README.md) | Stage → ArkWeb → packaged Web host | Local resource delivery, picker, navigation and foreground state |

## Choose an integration layer

* For the full client, start with the closest host above. [Engine core](../crates/engine-core/src/lib.rs)
  owns game sessions, menus, HUD, rendering and mixing. Native hosts share a
  window and presentation loop. Web hosts drive the worker. Configure native
  callbacks before entering the event loop. Give the client only files that
  the player explicitly selects or that belong to the app.
* For a custom interface, [rera21-client](../crates/client/src/lib.rs) supplies
  camera, layout, terrain and touch primitives. The [surface example](../crates/client/src/surface.rs)
  shows the conversion from physical pixels to logical contacts. Run it with
  `cargo test --locked -p rera21-client --doc`.
* For a separate lobby or renderer, use [the battle SDK](web/README.md) or
  [rera21-match](../crates/match). The host orders commands, feeds the match
  and presents results. The battle SDK has its own build and can run without
  the interactive client.

## Touch ownership

Keep each finger ID stable until release or cancellation. Supply backing
pixels, the current surface size and the canvas used to draw that frame to
`Contact::from_surface`. Pass logical contacts through the shared hit test and
gesture handling once. Cancel outstanding contacts on loss of input. Insets
protect interactive controls while the HUD can continue to the screen edge.
Platform code must not synthesize a second mouse action for a consumed touch.

The official gesture state machine lives in [touch.rs](../crates/client/src/touch.rs).
Presentation and game-specific actions live in [engine core](../crates/engine-core/src/hud).
Only ordered gameplay commands enter the simulation. Device coordinates,
local time, orientation, frame rate and layout preferences stay on the client.

## Community hosts

Maintain alternative control schemes, custom HUDs and their releases in
separate repositories. Pin dependencies to a tested Git revision and record
the revision with the host. There is no runtime gesture plug-in loader.
Shared fixes and reusable API improvements are welcome here. [Open an issue](https://github.com/ra2web/RERA21/issues/new)
or a focused PR with the platform, a reproducible input sequence, what the
public API cannot express, and the smallest additional capability you need.
Include cancellation and resize cases when proposing an input change.

## Check an adapter

1. Run the host's build instructions and verify an empty install reaches
   file selection. Supply your own game data. Keep signing credentials local.
2. Open both game modes. Select and move units, drag across the HUD, change
   zoom with two contacts and cancel building placement. Check that no extra
   command fires after a pause, rotation or resize.
3. Run `cargo test --locked -p rera21-client -p rera21-client-core` and
   `node --test apps/web/*.test.mjs apps/harmonyos/*.test.mjs` (Node 24).
   For changes to battle integration, run `./tools/check.sh compare-parallel`
   with the [worker build prerequisites](web/README.md#build) and Chrome.
