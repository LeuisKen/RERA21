//! Deterministic simulation primitives shared by native and Wasm frontends.
#![no_std]
#![forbid(unsafe_code)]
#![deny(
    clippy::float_arithmetic,
    clippy::needless_collect,
    clippy::redundant_clone
)]

extern crate alloc;

pub mod battle;
pub mod combat;
pub mod economy;
pub mod map;
pub mod movement;
pub mod orders;
pub mod spatial;
pub mod time;
pub mod triggers;
pub mod world;
