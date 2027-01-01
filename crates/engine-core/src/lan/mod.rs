//! Shared shell types. Native clients host transient rooms in the game process.
use crate::config::{Seat, Setup};
use serde::{Deserialize, Serialize};

#[cfg(not(target_arch = "wasm32"))]
mod room;
#[cfg(not(target_arch = "wasm32"))]
mod transport;
#[cfg(not(target_arch = "wasm32"))]
mod turn;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use room::Link;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use turn::Input;

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) enum Action {
    Browse,
    Host(String),
    Join(String, String),
    Close,
    Leave,
    Ready(bool),
    Start,
    Coop,
    Configure,
    ChangeSeat(Seat),
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct View {
    pub servers: Vec<Server>,
    pub room: Option<Room>,
    pub status: String,
    pub busy: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Server {
    pub address: String,
    pub name: String,
    pub map: String,
    pub players: usize,
    pub capacity: usize,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Room {
    pub local: usize,
    pub players: Vec<Player>,
    pub map: String,
    pub setup: Setup,
    pub speed: u32,
    pub address: String,
    pub capacity: usize,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Player {
    pub row: usize,
    pub name: String,
    pub ready: bool,
}

#[cfg(not(target_arch = "wasm32"))]
mod pacing;

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub(crate) struct Monitor {
    pub host: usize,
    pub local: usize,
    pub window: u32,
    pub migrating: bool,
    pub rows: Vec<NetRow>,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct NetRow {
    pub row: usize,
    pub name: String,
    pub rtt_ms: u32,
    pub lag: u32,
    pub tx_bps: u64,
    pub rx_bps: u64,
}
