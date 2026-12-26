//! Physical range for ground weapons. The grid identifies possible contacts,
//! including a moving unit that has reserved the next cell on its route.
use super::super::{Battle, KIND_BASE, range_square};

#[derive(Clone, Copy)]
pub(in crate::battle) struct VehicleReach {
    planar: u64,
    spatial: u64,
    allowance: u64,
}

impl VehicleReach {
    pub(super) fn planar_squared(self) -> u64 {
        self.planar
    }

    fn between(from: [i32; 3], target: [i32; 3], size: Option<(i32, i32)>) -> Self {
        let (mut dx, mut dy) = (
            i64::from(target[0]) - i64::from(from[0]),
            i64::from(target[1]) - i64::from(from[1]),
        );
        let mut allowance = 0;
        if let Some((w, h)) = size {
            dx += (i64::from(w) - 1) * 128;
            dy += (i64::from(h) - 1) * 128;
            allowance = (w as u64 + h as u64) * 64;
        }
        let dz = u64::from(from[2].abs_diff(target[2]));
        let xy = dx
            .unsigned_abs()
            .saturating_pow(2)
            .saturating_add(dy.unsigned_abs().saturating_pow(2));
        Self {
            planar: range_square(xy),
            spatial: range_square(xy.saturating_add(dz * dz)),
            allowance,
        }
    }

    /// Whole distance truncates after the square root. Compare squares at
    /// the next integer boundary to avoid a root for every candidate.
    pub(in crate::battle) fn within_horizontal(self, limit: u64) -> bool {
        self.planar < (limit + 1).saturating_pow(2)
    }

    pub(in crate::battle) fn below_minimum(self, minimum: u32) -> bool {
        self.spatial < u64::from(minimum).pow(2)
    }

    pub(in crate::battle) fn allows(self, range: i32, minimum: u32, arcing: bool) -> bool {
        if range == i32::MAX {
            return true;
        }
        if range <= 0 || self.below_minimum(minimum) {
            return false;
        }
        if arcing {
            self.within_horizontal(range as u64)
        } else {
            self.spatial < (range as u64 + self.allowance + 1).saturating_pow(2)
        }
    }
}

impl Battle {
    pub(in crate::battle) fn cell_reach_from(origin: [i32; 3], target: [i32; 3]) -> VehicleReach {
        VehicleReach::between(origin, target, None)
    }

    /// Resolve a surface shooter's range to a body above the terrain.
    /// The slot controls the source point. Below the air threshold only
    /// the range test uses ground Z; the projectile still sees the body.
    pub(in crate::battle) fn elevated_reach(
        &self,
        ai: usize,
        ti: usize,
        cell_rangefinding: bool,
    ) -> Option<VehicleReach> {
        let altitude = self.agents[ti].motion.air_height;
        if altitude == 0
            || self.agents[ai].mobility == super::super::MOBILITY_FLY
            || self.agents[ai].motion.air_height != 0
        {
            return None;
        }
        let mut origin = self.object_center_256(ai);
        if cell_rangefinding {
            origin[0] = (origin[0] + 128).div_euclid(256) * 256;
            origin[1] = (origin[1] + 128).div_euclid(256) * 256;
            origin[2] = self.floor_at_offset(ai, (0, 0)).0;
        }
        let mut target = self.fire_target_position(ai, ti);
        if !self.air_target(ti) {
            target[2] = target[2].saturating_sub(altitude.min(i32::MAX as u32 / 2) as i32);
        }
        Some(VehicleReach::between(origin, target, None))
    }

    /// Cell-based weapons aim from the launcher's floor centre to the
    /// live target spot. The target can occupy a fractional infantry slot.
    pub(in crate::battle) fn cell_weapon_reach(&self, ai: usize, ti: usize) -> VehicleReach {
        let u = self.units[ai];
        let (z, _) = self.floor_at_offset(ai, (0, 0));
        self.vehicle_reach_from(ai, ti, [u.x * 256, u.y * 256, z])
    }

    pub(in crate::battle) fn vehicle_reach(&self, ai: usize, ti: usize) -> VehicleReach {
        self.vehicle_reach_from(ai, ti, self.surface_position_at(ai).0)
    }

    pub(in crate::battle) fn vehicle_reach_from(
        &self,
        ai: usize,
        ti: usize,
        origin: [i32; 3],
    ) -> VehicleReach {
        let t = self.units[ti];
        let size =
            (t.kind == KIND_BASE).then(|| self.footprint(t.id).map_or((1, 1), |f| (f.w, f.h)));
        VehicleReach::between(origin, self.fire_target_position(ai, ti), size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arc_and_direct_reach_share_the_minimum_but_use_different_maxima() {
        let deck = VehicleReach::between([0; 3], [768, 1024, 416], None);
        assert!(deck.allows(1280, 1300, true));
        assert!(!deck.allows(1280, 0, false));
        assert!(!deck.allows(1280, 1350, true));
        let level = VehicleReach::between([0; 3], [768, 1024, 0], None);
        assert!(level.allows(1280, 1280, false));
        assert!(!level.allows(1279, 0, true));
        assert!(level.allows(i32::MAX, u32::MAX, false));
    }

    #[test]
    fn building_centres_are_symmetric_and_only_direct_fire_gets_extra_reach() {
        let west = VehicleReach::between([0; 3], [1024, -384, 0], Some((4, 4)));
        let east = VehicleReach::between([2816, 0, 0], [1024, -384, 0], Some((4, 4)));
        for r in [west, east] {
            assert!(!r.allows(1280, 0, true));
            assert!(r.allows(1408, 0, true));
            assert!(r.allows(896, 0, false));
            assert!(!r.allows(895, 0, false));
        }
    }
}
