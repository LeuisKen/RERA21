/// Special missions have their own player layout, even in campaign sessions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MapKind {
    Standard,
    Campaign,
    SpecialMission { player_layout_valid: bool },
}

/// Values extracted by the map reader before full object validation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MapHeader {
    pub kind: MapKind,
    pub ini_format: u32,
    pub starting_locations: u32,
    pub max_tile: u32,
}

/// The caller looks up the map's theater in the selected profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MapPolicy {
    pub min_ini_format: u32,
    pub min_standard_starts: u32,
    /// Inclusive maximum tile number, or None for an unsupported theater.
    pub theater_max_tile: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MapRejection {
    IniFormat,
    SpecialMissionPlayer,
    StartingLocations,
    Theater,
    TileSet,
}
