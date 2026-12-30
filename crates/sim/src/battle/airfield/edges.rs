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
            top,
            span,
            rows: 2 * height,
        }
    }

    /// Aircraft approach the playfield from a cell just outside it. Elevated
    /// terrain can move the actual boundary away from the local rectangle.
    pub fn exterior_cell(self, b: &mut Battle, edge: AirEdge) -> Option<(i32, i32)> {
        if self.span <= 0 || self.rows <= 0 {
            return None;
        }
        if !b.has_playable_mask() {
            return Some(self.edge_cell(b, edge));
        }
        let projected = |col, row| {
            let u = self.left + col;
            let v: i32 = self.top + row;
            (u + (v + 1).div_euclid(2), self.width - u + v.div_euclid(2))
        };
        let horizontal = matches!(edge, AirEdge::North | AirEdge::South);
        let length = if horizontal { self.span } else { self.rows };
        let start = if edge == AirEdge::West {
            b.airlift_entry_index(length as u32 + 1) as i32 - 1
        } else {
            b.airlift_entry_index(length as u32) as i32
        };
        if edge == AirEdge::South {
            // Southern entries choose uniformly among columns, each with
            // its own first outside row across the terrain elevation range.
            let candidate = |battle: &Battle, u| {
                (0..15)
                    .map(|d| projected(u, self.rows + d))
                    .find(|&(x, y)| !battle.cell_playable(x, y))
            };
            let n = (0..self.span).filter_map(|u| candidate(b, u)).count();
            if n == 0 {
                return None;
            }
            let index = b.airlift_entry_index(n as u32) as usize;
            return (0..self.span).filter_map(|u| candidate(b, u)).nth(index);
        }
        (0..length)
            .map(|offset| {
                let p = (start + offset) % length;
                match edge {
                    AirEdge::North => projected(p, 0),
                    AirEdge::East => projected(self.span, p),
                    AirEdge::West => projected(0, p),
                    AirEdge::South => unreachable!(),
                }
            })
            .find(|&(x, y)| !b.cell_playable(x, y))
            .or_else(|| Some(projected(1, self.span / 2)))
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
        let (u, v) = (self.left + col, 2 * self.top - 4 + row);
        (
            u + v.div_euclid(2) + 1,
            self.width - u + (v + 1).div_euclid(2),
        )
    }
}

#[derive(Default)]
pub(super) struct Routes {
    map: Option<Airspace>,
    open_water: Option<alloc::vec::Vec<u8>>,
    by_side: BTreeMap<u8, AirEdge>,
    by_house: BTreeMap<u32, AirEdge>,
}

impl Battle {
    /// Row-major, low bit first. Shore tiles and cliffs can differ from
    /// the navigable water mask, which remains the default for plain maps.
    pub fn set_open_water_tiles(&mut self, bits: alloc::vec::Vec<u8>) {
        self.airfield.routes.open_water = Some(bits);
    }

    fn open_water_tile(&self, (x, y): (i32, i32)) -> bool {
        let Some(bits) = &self.airfield.routes.open_water else {
            return self.cell_is_water(x, y);
        };
        self.cell_index(x, y)
            .is_some_and(|i| bits.get(i / 8).is_some_and(|b| b & (1 << (i % 8)) != 0))
    }

    /// Only open water redirects the flight. Leave the original designation
    /// intact when the search has no valid replacement.
    pub fn paradrop_destination(&mut self, target: (i32, i32)) -> (i32, i32) {
        if !self.open_water_tile(target) {
            return target;
        }
        self.ensure_occupancy();
        self.nearby_foot_cell(target, self.tick)
            .filter(|&near| near != (0, 0) && !self.open_water_tile(near))
            .unwrap_or(target)
    }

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

    /// The caller's edge for a fresh team, or an individual aircraft's
    /// retreat destination. House declarations take precedence over sides.
    pub fn airstrike_edge(&mut self, id: u32) -> Option<(i32, i32)> {
        let i = self.index_of(id)?;
        let map = self.airfield.routes.map?;
        map.exterior_cell(self, self.withdrawal_edge(i))
    }

    /// Find a playable flight column near the exterior edge seed.
    pub fn airstrike_entry(&self, edge: (i32, i32)) -> Option<(i32, i32)> {
        self.nearby_projected_cell(edge, None, 0, self.tick.saturating_sub(1), |cell, _, _| {
            self.terrain_passable_at(cell, super::MOBILITY_FLY)
        })
    }

    pub(in crate::battle) fn exit_course(&mut self, edge: AirEdge) -> Option<(i32, i32)> {
        let map = self.airfield.routes.map?;
        Some(map.edge_cell(self, edge))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_TANK, Unit};
    use alloc::vec;

    #[test]
    fn paradrop_redirects_only_open_water_and_uses_the_current_step() {
        // The first dry ring runs across the north bank.
        let mut b = Battle::new(12, 12, vec![], vec![false; 144]);
        b.set_campaign(true);
        b.set_surfaces((0..144).map(|i| i / 12 >= 4).collect(), vec![false; 144]);
        let water = (6, 6);
        for n in 0..7 {
            assert_eq!(b.paradrop_destination(water), (3 + n, 3));
            b.tick();
        }
        let mut water_set = vec![0; 18];
        let i = 6 * 12 + 6;
        water_set[i / 8] |= 1 << (i % 8);
        b.set_open_water_tiles(water_set);
        assert_eq!(b.paradrop_destination((7, 6)), (7, 6));
        assert_eq!(b.paradrop_destination(water), (3, 3));
        assert_eq!(b.paradrop_destination((4, 2)), (4, 2));
        b.set_surfaces(vec![true; 144], vec![false; 144]);
        assert_eq!(b.paradrop_destination(water), water);
    }

    #[test]
    fn airstrike_shares_a_playable_column_on_the_callers_own_edge() {
        let host = Unit {
            id: 1,
            side: 0,
            kind: KIND_TANK,
            x: 36,
            y: 32,
            hp: 100,
        };
        for lift in [0, 2, 5] {
            let mut b = Battle::new(80, 80, vec![host], vec![false; 6400]);
            b.seed_scenario(33);
            b.set_campaign(true);
            b.configure_mission_houses(Some(3), []);
            b.assign_mission_house(1, 3);
            b.set_airspace(Some(Airspace::new(36, 2, 3, 32, 26)));
            b.set_air_side_edge(0, AirEdge::South);
            b.set_air_house_edge(3, AirEdge::North);
            let top = 36 + 1 + 2 * 3 + lift;
            assert!(
                b.set_playable(
                    (0..6400)
                        .map(|cell| {
                            let (x, y) = (cell % 80, cell / 80);
                            (top..=top + 53).contains(&(x + y)) && (4..=66).contains(&(x - y + 35))
                        })
                        .collect()
                )
            );
            let seed = b.airstrike_edge(1).unwrap();
            assert!(!b.cell_playable(seed.0, seed.1));
            let (x, y) = b.airstrike_entry(seed).unwrap();
            assert!(b.cell_playable(x, y));
            assert!((top..=top + 1).contains(&(x + y)));
            for id in [2, 3] {
                assert!(b.place_airstrike(Unit { id, x, y, ..host }, 1, 900));
                assert_eq!(b.mission_house(id), Some(3));
                assert_eq!(b.airstrike_entry(seed), Some((x, y)));
                let route = b.airstrike_edge(id).unwrap();
                assert!(route.0 + route.1 < top);
            }
            let cell = b.cell_index(x, y).unwrap();
            assert_eq!(b.air_transit[&cell].len(), 1);
        }
    }
}
