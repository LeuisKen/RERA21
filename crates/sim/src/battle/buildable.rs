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

    pub(super) fn buildable_land_at(&self, x: i32, y: i32) -> bool {
        let Some(i) = self.cell_index(x, y) else {
            return false;
        };
        let ore = self
            .construction
            .minerals
            .get(i / 64)
            .is_some_and(|word| word & (1u64 << (i % 64)) != 0);
        // A live resource overlay occupies a foundation even when its underlying
        // land class is buildable. It does not occupy the movement grid.
        if ore {
            return false;
        }
        let land = self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .map_or(LandKind::Clear, |cell| cell.land);
        self.construction.permitted & (1 << land as u8) != 0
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
}
