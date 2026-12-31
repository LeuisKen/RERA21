//! rera21-desktop binary entry: native shell only; wasm32 is explicitly unsupported.

#[cfg(not(target_arch = "wasm32"))]
mod art;
#[cfg(not(target_arch = "wasm32"))]
mod asset_setup;
#[cfg(not(target_arch = "wasm32"))]
mod audio;
#[cfg(not(target_arch = "wasm32"))]
mod bottom;
#[cfg(not(target_arch = "wasm32"))]
mod branding;
#[cfg(not(target_arch = "wasm32"))]
mod campaign;
#[cfg(not(target_arch = "wasm32"))]
mod canvas;
#[cfg(not(target_arch = "wasm32"))]
mod commands;
#[cfg(not(target_arch = "wasm32"))]
mod config;
#[cfg(not(target_arch = "wasm32"))]
mod cursor;
#[cfg(not(target_arch = "wasm32"))]
mod decor;
#[cfg(not(target_arch = "wasm32"))]
mod display;
#[cfg(not(target_arch = "wasm32"))]
mod fog;
#[cfg(not(target_arch = "wasm32"))]
mod game;
#[cfg(not(target_arch = "wasm32"))]
mod hud;
#[cfg(not(target_arch = "wasm32"))]
mod input;
#[cfg(not(target_arch = "wasm32"))]
mod library;
mod lighting;
#[cfg(not(target_arch = "wasm32"))]
mod map_export;
#[cfg(not(target_arch = "wasm32"))]
mod map_store;
#[cfg(not(target_arch = "wasm32"))]
mod menu;
#[cfg(not(target_arch = "wasm32"))]
mod mod_session;
#[cfg(not(target_arch = "wasm32"))]
mod mods;
#[cfg(not(target_arch = "wasm32"))]
mod motion;
#[cfg(not(target_arch = "wasm32"))]
mod pips;
#[cfg(not(target_arch = "wasm32"))]
mod placement;
#[cfg(not(target_arch = "wasm32"))]
mod platform;
#[cfg(not(target_arch = "wasm32"))]
mod present;
#[cfg(not(target_arch = "wasm32"))]
mod scenario;
#[cfg(not(target_arch = "wasm32"))]
mod scene;
#[cfg(not(target_arch = "wasm32"))]
mod seat_color;
#[cfg(not(target_arch = "wasm32"))]
mod settings;
#[cfg(not(target_arch = "wasm32"))]
mod terrain;

#[cfg(not(target_arch = "wasm32"))]
const BUILD_LABEL: &str = env!("RERA21_BUILD_LABEL");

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
    if let Err(err) = config::Config::parse().and_then(platform::run) {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {
    eprintln!("rera21-desktop does not support the wasm32 target");
    std::process::exit(1);
}
