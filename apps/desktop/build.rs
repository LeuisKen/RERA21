fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Windows defaults to 1 MB, too small for match startup.
    const STACK_BYTES: u32 = 8 * 1024 * 1024;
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
