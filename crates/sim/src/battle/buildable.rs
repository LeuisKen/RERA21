//! Construction accepts a land type, independent of movement and of initial map objects.
use super::Battle;
use crate::map::terrain::LandKind;
use alloc::vec::Vec;

#[derive(Clone, Debug)]
pub(super) struct Construction {
    permitted: u16,
    minerals: Vec<u64>,
    revision: u64,
}

impl Default for Construction {
    fn default() -> Self {
        Self {
            permitted: (1 << LandKind::Clear as u8)
                | (1 << LandKind::Road as u8)
                | (1 << LandKind::Rough as u8),
            minerals: Vec::new(),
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

    pub fn construction_revision(&self) -> u64 {
        self.construction.revision
    }

    pub(super) fn mineral_present_at(&self, i: usize) -> bool {
        self.construction
            .minerals
            .get(i / 64)
            .is_some_and(|word| word & (1u64 << (i % 64)) != 0)
    }

    pub(super) fn buildable_land_at(&self, x: i32, y: i32) -> bool {
        let Some(i) = self.cell_index(x, y) else {
            return false;
        };
        // A live resource overlay occupies a foundation even when its underlying
        // land class is buildable. It does not occupy the movement grid.
        if self.mineral_present_at(i) {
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
