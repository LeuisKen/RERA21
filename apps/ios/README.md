# iOS host

The [official client](../../sdk/README.md) runs in a native iOS application.
Swift configures the sandbox, file picker, font provider and audio session.
The [Rust bridge](src/lib.rs) registers callbacks before the shared event loop starts.

On macOS, install Xcode and XcodeGen. From the repository root run

```sh
rustup target add aarch64-apple-ios
sh tools/build-ios.sh --device --release
open apps/ios/RERA21.xcodeproj
```

Select a signing team in Xcode and run the RERA21 scheme on your device.
For an Apple silicon simulator, install `aarch64-apple-ios-sim` and use
`--sim` in place of `--device`. Run the script again after changing Rust
code. Edit `project.yml` for project settings. The generated Xcode project
and static libraries stay local.

Import your own game files from Files. Test landscape in both directions,
file picker cancellation, safe areas and foreground recovery during a match.

## Local testing with bundled data

For an offline build, stage a flat folder named `GameData` in the app's
resource directory before signing. Keep the source data and staged app
outside the repository. Only include files you have permission to package.
An ordinary build contains no game archives.

The app resolves its read-only data directory on every launch. Settings,
saves, imported maps and installed mods remain in the writable sandbox.
Use the in-game resource manager to switch between the installed games.
In the skirmish map manager, select an individual file from the library tab
or choose a folder from the directory tab.
