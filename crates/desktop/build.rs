//! Windows reserves 1 MB of stack for the main thread, which overflows while a
//! match starts. Reserve 8 MB, the usual main-thread size on macOS and Linux.

const STACK_BYTES: u32 = 8 * 1024 * 1024;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Read the target from Cargo: cfg!(windows) would describe the build host.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let arg = match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => format!("/STACK:{STACK_BYTES}"),
        _ => format!("-Wl,--stack,{STACK_BYTES}"),
    };
    println!("cargo:rustc-link-arg-bins={arg}");
}
