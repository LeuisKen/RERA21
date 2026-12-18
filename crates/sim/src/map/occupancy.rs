use alloc::vec::Vec;

/// Unique entity IDs in entry order for one occupied tile.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct Occupants(Vec<u32>);
