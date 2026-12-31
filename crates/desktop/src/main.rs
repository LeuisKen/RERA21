//! Native windowed and offscreen client entry point.
#[cfg(not(target_arch = "wasm32"))]
use rera21_client_core::{BUILD_LABEL, run_desktop};

#[cfg(not(target_arch = "wasm32"))]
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

#[cfg(target_arch = "wasm32")]
fn main() {
    eprintln!("rera21-desktop does not support the wasm32 target");
    std::process::exit(1);
}
