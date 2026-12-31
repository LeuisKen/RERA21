//! Construction accepts a land type, independent of movement and of initial map objects.
use super::Battle;
use crate::map::terrain::LandKind;
use alloc::vec::Vec;

#[derive(Clone, Debug)]
pub(super) struct Construction {
    permitted: u16,
    minerals: Vec<u64>,
    /// Cells under map buildings that are never shown and never leave.
    hidden: Vec<usize>,
    revision: u64,
}

impl Default for Construction {
    fn default() -> Self {
        Self {
            permitted: (1 << LandKind::Clear as u8)
                | (1 << LandKind::Road as u8)
                | (1 << LandKind::Rough as u8),
            minerals: Vec::new(),
            hidden: Vec::new(),
            revision: 0,
        }
    }
}

impl Battle {
    pub fn set_buildable_land(&mut self, land: LandKind, allowed: bool) {
        let bit = 1 << land as u8;
        let old = self.construction.permitted;
        self.construction.permitted = if allowed { old | bit } else { old & !bit };
        if old != self.construction.permitted {
            self.construction.revision = self.construction.revision.wrapping_add(1);
        }
    }

    /// Keep buildings off the cells of light posts and other hidden map
    /// buildings. Units pass over them.
    pub fn reserve_hidden_cells(&mut self, cells: &[[i32; 2]]) {
        let mut hidden: Vec<usize> = cells
            .iter()
            .filter_map(|&[x, y]| self.cell_index(x, y))
            .collect();
        hidden.sort_unstable();
        hidden.dedup();
        self.construction.hidden = hidden;
        self.construction.revision = self.construction.revision.wrapping_add(1);
    }

    /// Only changes in presence invalidate a failed search. Density and art do not.
    pub fn set_mineral_present(&mut self, x: i32, y: i32, present: bool) {
        let Some(i) = self.cell_index(x, y) else {
            return;
        };
        let sites = &mut self.construction;
        if sites.minerals.is_empty() {
            if !present {
                return;
            }
            sites.minerals.resize(self.blocked.len().div_ceil(64), 0);
        }
        let mask = 1u64 << (i % 64);
        let word = &mut sites.minerals[i / 64];
        if (*word & mask != 0) != present {
            *word ^= mask;
            sites.revision = sites.revision.wrapping_add(1);
        }
    }

    pub(super) fn invalidate_construction(&mut self) {
        self.construction.revision = self.construction.revision.wrapping_add(1);
    }

    pub fn construction_revision(&self) -> u64 {
        self.construction.revision
    }

    pub(super) fn mineral_present_at(&self, i: usize) -> bool {
        self.construction
            .minerals
            .get(i / 64)
            .is_some_and(|word| word & (1u64 << (i % 64)) != 0)
    }

    /// Check the current ground at the moment a deposit is created. A moving
    /// unit is allowed to stand over a new deposit, unlike a foundation.
    pub fn mineral_land_open(&self, x: i32, y: i32) -> bool {
        self.buildable_land_at(x, y, false)
            && !self.field_has_live_crate(x, y)
            && self.terrain_grid().is_none_or(|grid| {
                grid.get(x, y).is_some_and(|cell| {
                    !cell.wall
                        && !cell.terrain_object
                        && cell.bridge == crate::map::terrain::BridgeDeck::None
                })
            })
    }

    pub(super) fn buildable_land_at(&self, x: i32, y: i32, allow_rubble: bool) -> bool {
        let Some(i) = self.cell_index(x, y) else {
            return false;
        };
        // A live resource overlay occupies a foundation even when its underlying
        // land class is buildable. It does not occupy the movement grid.
        if self.mineral_present_at(i)
            || self.construction.hidden.binary_search(&i).is_ok()
            || (!allow_rubble && self.rubble_at(x, y))
        {
            return false;
        }
        // Foundations need flat ground. Vehicles may still cross the ramp.
        let (land, ramp) = self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .map_or((LandKind::Clear, 0), |cell| (cell.land, cell.ramp));
        ramp == 0 && self.construction.permitted & (1 << land as u8) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hidden_map_building_only_keeps_foundations_away() {
        let mut b = Battle::new(10, 10, Vec::new(), alloc::vec![false; 100]);
        let revision = b.construction_revision();
        b.reserve_hidden_cells(&[[4, 5], [4, 5], [-1, 3]]);
        assert_ne!(b.construction_revision(), revision);
        assert!(!b.can_build(3, 4, 2, 2));
        assert!(b.can_build(5, 4, 2, 2));
        assert!(b.can_place(3, 4, 2, 2), "units still pass");
    }

    #[test]
    fn live_overlays_are_independent_of_terrain_and_visibility() {
        let mut b = Battle::new(13, 10, Vec::new(), alloc::vec![false; 130]);
        b.set_buildable_land(LandKind::Tiberium, true);
        for &(x, y) in &[(11, 4), (12, 4), (12, 9)] {
            b.set_mineral_present(x, y, true);
            let stamp = b.construction_revision();
            b.set_mineral_present(x, y, true);
            assert_eq!(stamp, b.construction_revision());
            assert!(b.can_place(x - 1, y - 1, 2, 2));
            assert!(!b.can_build(x - 1, y - 1, 2, 2));
            assert!(!b.placement_cell_clear(x, y, false, |_| false));
            b.set_mineral_present(x, y, false);
            assert!(b.can_build(x - 1, y - 1, 2, 2));
        }
        b.set_buildable_land(LandKind::Clear, false);
        assert!(!b.can_build(0, 0, 1, 1));
        assert!(b.can_place(0, 0, 1, 1));
    }

    #[test]
    fn a_single_ramp_cell_rejects_new_foundations_but_not_map_objects_or_movement() {
        use crate::battle::{KIND_BASE, KIND_TANK, SIDE_PLAYER, Unit};
        use crate::map::terrain::Grid;
        let unit = |id, x, y, kind| Unit {
            id,
            side: SIDE_PLAYER,
            x,
            y,
            hp: 100,
            kind,
        };
        let mut b = Battle::new(
            12,
            12,
            alloc::vec![unit(1, 3, 3, KIND_TANK), unit(2, 8, 8, KIND_BASE)],
            alloc::vec![false; 144],
        );
        let grid = Grid::from_surface(12, 12, &[13; 144], &[0; 144]).unwrap();
        assert!(b.bind_terrain(grid));
        b.set_campaign(true);
        assert!(b.can_build(4, 4, 2, 2));
        assert!(b.can_unfold(SIDE_PLAYER, 1, 4, 4));
        for (x, y) in [(5, 5), (9, 9)] {
            b.terrain_grid_mut().unwrap().get_mut(x, y).unwrap().ramp = 1;
        }

        assert!(!b.can_build(4, 4, 2, 2));
        assert!(!b.placement_cell_clear(5, 5, false, |_| false));
        assert!(!b.can_unfold(SIDE_PLAYER, 1, 4, 4));
        assert!(!b.morph_unit(1, 2, 2, KIND_BASE, 100, 4, 4));
        assert!(b.can_unfold(SIDE_PLAYER, 1, 3, 3));

        assert!(b.can_place(5, 5, 1, 1));
        assert!(b.reserve_structure(2, 2, 2));
    }
}
