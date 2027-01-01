//! Native windowed and offscreen client entry point.
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
use rera21_client_core::{BUILD_LABEL, run_desktop};

#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
fn main() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--version" || arg == "-V")
    {
        println!(
            "{}",
            if BUILD_LABEL.is_empty() {
                "RERA21"
            } else {
                BUILD_LABEL
            }
        );
        return;
    }
    if let Err(err) = run_desktop() {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

#[cfg(any(target_arch = "wasm32", target_os = "android"))]
fn main() {
    eprintln!("Use the platform-specific host for this target");
    std::process::exit(1);
}
