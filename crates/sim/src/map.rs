pub mod footprint;
pub mod occupancy;
pub mod projection;
pub mod terrain;

pub use occupancy::{
    INFANTRY_SUB_CELLS, Layer, OccupationBits, Occupants, SubCellList, SubCellSlots, TileMap,
};
pub use terrain::{
    BridgeDeck, Cell, EdgeLink, Grid, IslandBank, IslandKey, LandKind, SpeedClass, pack_deck,
    pick_sub_cell, terrain_byte_from_surface, unpack_deck,
};
