//! Aircraft use the current map rectangle for both entry and withdrawal.
use super::{BTreeMap, Battle};

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub enum AirEdge {
    #[default]
    North,
    East,
    South,
    West,
}

impl AirEdge {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "east" => Some(Self::East),
            "south" => Some(Self::South),
            "west" => Some(Self::West),
            "north" => Some(Self::North),
            _ => None,
        }
    }

    // Map edge order follows the clockwise movement circle.
    pub fn heading(self) -> u8 {
        match self {
            Self::North => 0,
            Self::East => 64,
            Self::South => 128,
            Self::West => 192,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Airspace {
    width: i32,
    left: i32,
    top: i32,
    span: i32,
    rows: i32,
}

impl Airspace {
    /// The map width and local rectangle are in map-file cells.
    pub fn new(width: i32, left: i32, top: i32, span: i32, height: i32) -> Self {
        Self {
            width,
            left,
            top: 2 * top - 4,
            span,
            rows: 2 * height,
        }
    }

    pub fn edge_cell(self, b: &mut Battle, edge: AirEdge) -> (i32, i32) {
        let horizontal = matches!(edge, AirEdge::North | AirEdge::South);
        let index =
            b.airlift_entry_index(if horizontal { self.span } else { self.rows } as u32) as i32;
        let (col, row) = match edge {
            AirEdge::North => (index, -1),
            AirEdge::East => (self.span, index),
            AirEdge::South => (index, self.rows + 1),
            AirEdge::West => (-1, index),
        };
        let (u, v) = (self.left + col, self.top + row);
        (
            u + v.div_euclid(2) + 1,
            self.width - u + (v + 1).div_euclid(2),
        )
    }
}

#[derive(Default)]
pub(super) struct Routes {
    map: Option<Airspace>,
    by_side: BTreeMap<u8, AirEdge>,
    by_house: BTreeMap<u32, AirEdge>,
}

impl Battle {
    pub fn set_airspace(&mut self, map: Option<Airspace>) {
        self.airfield.routes.map = map;
    }

    pub fn set_air_side_edge(&mut self, side: u8, edge: AirEdge) {
        self.airfield.routes.by_side.insert(side, edge);
    }

    pub fn set_air_house_edge(&mut self, house: u32, edge: AirEdge) {
        self.airfield.routes.by_house.insert(house, edge);
    }

    pub(in crate::battle) fn withdrawal_edge(&self, i: usize) -> AirEdge {
        let routes = &self.airfield.routes;
        self.agents[i]
            .house
            .and_then(|(h, _)| routes.by_house.get(&h))
            .or_else(|| routes.by_side.get(&self.units[i].side))
            .copied()
            .unwrap_or_default()
    }

    pub(in crate::battle) fn exit_course(&mut self, edge: AirEdge) -> Option<(i32, i32)> {
        let map = self.airfield.routes.map?;
        Some(map.edge_cell(self, edge))
    }
}
