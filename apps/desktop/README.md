# Desktop host

Run `cargo run --locked -p rera21-desktop --release` from the repository root.
To verify the build label without opening a window, append `-- --version`.
The [launcher](src/main.rs) and Windows stack options belong to this binary.
The [shared client](../../sdk/README.md) owns the native window loop, game and
rendering. Run the client tests from the repository root with
`cargo test --locked -p rera21-client -p rera21-client-core -p rera21-desktop`.
