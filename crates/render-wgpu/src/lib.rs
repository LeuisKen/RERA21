//! Opt-in native preview backend. The simulation and platform launcher never link it.
#![forbid(unsafe_code)]

#[cfg(all(feature = "preview", not(target_arch = "wasm32")))]
pub mod preview;
